//! Critical security, concurrency, FTS5 backfill, query plan, and anti-recall invariant tests.

use std::path::Path;
use std::sync::atomic::Ordering;

use zalo_domain::i18n::Lang;

use crate::sqlite::connection::{
    apply_sqlcipher_key, open_connection_at_with_timeout, read_account_uid_from_db_with_key,
};
use crate::sqlite::migrations::init_schema;
use crate::sqlite::testutil::TempDir;
use crate::sqlite::{CacheMessage, Db, SyncMsgRow};
use crate::vault;

#[test]
fn crit_01_sqlite_busy_does_not_rename_or_wipe_db_while_not_a_database_rotates() {
    let dir = TempDir::new("crit01-busy-vs-notadb");
    let db_file = dir.0.join("zaly.db");
    let key_a = vault::derive_db_key_hex(&[0x11u8; 32], "u_crit01");
    let key_b = vault::derive_db_key_hex(&[0x22u8; 32], "u_crit01");

    {
        let db = Db::open_with_key(&dir.0, Some(&key_a)).expect("open encrypted db");
        db.set_setting("account_uid", "u_crit01");
        assert!(db.cache_message(&CacheMessage {
            thread_id: "t1",
            direction: "me",
            text: "Tin quan trọng không được mất khi SQLITE_BUSY",
            ts: 1_000,
            msg_id: Some("m_keep_1"),
            cli_msg_id: Some("c_keep_1"),
            msg_type: "webchat",
            ..Default::default()
        }));
    }

    let count_locked_baks = |p: &Path| -> usize {
        std::fs::read_dir(p)
            .unwrap()
            .flatten()
            .filter(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                n.contains(".locked-") && n.ends_with(".bak")
            })
            .count()
    };

    {
        let blocker = rusqlite::Connection::open(&db_file).expect("open blocker");
        apply_sqlcipher_key(&blocker, &key_a).expect("key blocker");
        blocker
            .execute_batch("PRAGMA locking_mode=EXCLUSIVE; BEGIN EXCLUSIVE; INSERT INTO settings(key,value) VALUES ('_lock_probe','1') ON CONFLICT(key) DO UPDATE SET value='1';")
            .expect("acquire exclusive lock");

        let busy_res = open_connection_at_with_timeout(&db_file, Some(&key_a), 40);
        assert!(busy_res.is_err());
        assert_eq!(count_locked_baks(&dir.0), 0);
        let _ = read_account_uid_from_db_with_key(&db_file, None, None);

        let _ = blocker.execute_batch("ROLLBACK; PRAGMA locking_mode=NORMAL;");
    }

    {
        let db = Db::open_with_key(&dir.0, Some(&key_a)).expect("reopen after busy");
        let hist = db.history("t1", None, None, 10).expect("history");
        assert_eq!(hist.len(), 1);
        assert_eq!(
            hist[0].text,
            "Tin quan trọng không được mất khi SQLITE_BUSY"
        );
    }

    {
        let _fresh = open_connection_at_with_timeout(&db_file, Some(&key_b), 100)
            .expect("NotADatabase rotates to .locked-*.bak and opens fresh DB");
        assert!(count_locked_baks(&dir.0) >= 1);
    }
}

#[test]
fn crit_02_account_owner_uid_and_db_gen_advance_across_switches() {
    let dir = TempDir::new("crit02-owner-gen");
    let plain = Db::open(&dir.0.join("plain.db")).expect("open plain");
    assert_eq!(plain.current_owner_uid(), None);
    assert!(!plain.matches_owner("1001"));
    assert!(!plain.matches_owner(""));

    let db = Db::open_for_account(&dir.0, " 1001 ").expect("open acct 1001");
    assert_eq!(db.current_owner_uid().as_deref(), Some("1001"));
    assert!(db.matches_owner("1001"));
    assert!(db.matches_owner(" 1001 "));
    assert!(!db.matches_owner("2002"));
    let g1 = db.current_db_gen();

    db.switch_account(&dir.0, "2002").expect("switch 2002");
    let g2 = db.current_db_gen();
    assert!(g2 > g1);
    assert_eq!(db.current_owner_uid().as_deref(), Some("2002"));
    assert!(db.matches_owner("2002"));
    assert!(!db.matches_owner("1001"));

    db.switch_to_empty().expect("switch_to_empty");
    let g3 = db.current_db_gen();
    assert!(g3 > g2);
    assert_eq!(db.current_owner_uid(), None);
    assert!(!db.matches_owner("2002"));
}

#[test]
fn crit_03_fts5_large_db_backfill_zero_trigger_overlap_and_survives_restart_cursor() {
    let dir = TempDir::new("crit03-fts5-no-corrupt-vtab");
    let db = Db::open(&dir.0).expect("open db");

    {
        let mut conn = db.lock().unwrap();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        {
            let mut ins = tx
                .prepare(
                    "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, cli_msg_id, msg_type)
                     VALUES ('t_big', 'them', 'An', ?1, ?2, ?3, ?4, 'webchat')",
                )
                .unwrap();
            for i in 1..=5200i64 {
                ins.execute(rusqlite::params![
                    format!("Nội dung kiểm thử FTS5 dòng số {i}"),
                    i * 100,
                    format!("mb_{i}"),
                    format!("cb_{i}"),
                ])
                .unwrap();
            }
        }
        tx.execute(
            "INSERT INTO settings(key, value) VALUES ('fts5_ready_v2', '0')
             ON CONFLICT(key) DO UPDATE SET value = '0'",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO settings(key, value) VALUES ('fts5_cursor_id', '0')
             ON CONFLICT(key) DO UPDATE SET value = '0'",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
        init_schema(&conn).expect("init_schema large db");

        let main_trig_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='trigger' AND name IN ('messages_ai','messages_ad','messages_au')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(main_trig_cnt, 0);
    }
    db.fts_ready.store(false, Ordering::Release);

    assert!(!db.run_fts5_backfill_step(2000).unwrap());
    assert_eq!(db.setting("fts5_cursor_id").as_deref(), Some("2000"));

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_big",
        direction: "them",
        sender: "An",
        text: "Tin mới chèn lúc đang backfill dở dang",
        ts: 999_000,
        msg_id: Some("mb_new_during"),
        cli_msg_id: Some("cb_new_during"),
        msg_type: "webchat",
        ..Default::default()
    }));
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "UPDATE messages SET text = 'Đã sửa dòng 150 đã qua cursor' WHERE msg_id = 'mb_150'",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE messages SET text = 'Đã sửa dòng 3500 chưa qua cursor' WHERE msg_id = 'mb_3500'",
            [],
        )
        .unwrap();
    }
    assert_eq!(
        db.delete_messages_by_ids(&["mb_250".to_string(), "mb_3600".to_string()]),
        2
    );

    {
        let conn = db.lock().unwrap();
        init_schema(&conn).expect("re-init at cur=2000");
    }
    assert!(!db.run_fts5_backfill_step(2000).unwrap());
    assert!(db.run_fts5_backfill_step(2000).unwrap());
    assert_eq!(db.setting("fts5_ready_v2").as_deref(), Some("1"));
    assert_eq!(db.setting("fts5_cursor_id").as_deref(), Some("0"));

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_big",
        direction: "me",
        text: "Tin chèn sau khi hoàn tất backfill",
        ts: 1_000_000,
        msg_id: Some("mb_after"),
        cli_msg_id: Some("cb_after"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert_eq!(db.recall_messages_by_ids(&["mb_500".to_string()]), 1);
    assert_eq!(db.delete_messages_by_ids(&["mb_501".to_string()]), 1);

    {
        let conn = db.lock().unwrap();
        conn.execute(
            "INSERT INTO messages_fts(messages_fts) VALUES('integrity-check')",
            [],
        )
        .expect("FTS5 integrity-check must pass cleanly");
    }

    let hit1 = db
        .search_message_rows(Some("t_big"), "dòng 150 đã qua cursor", 10)
        .unwrap();
    assert_eq!(hit1.len(), 1);
    let hit2 = db
        .search_message_rows(Some("t_big"), "dòng 3500 chưa qua cursor", 10)
        .unwrap();
    assert_eq!(hit2.len(), 1);
    let hit3 = db
        .search_message_rows(Some("t_big"), "bắt đầu", 10)
        .unwrap();
    assert!(hit3.is_empty());
    let hit_during = db
        .search_message_rows(Some("t_big"), "đang backfill dở dang", 10)
        .unwrap();
    assert_eq!(hit_during.len(), 1);
    let hit_after = db
        .search_message_rows(Some("t_big"), "hoàn tất backfill", 10)
        .unwrap();
    assert_eq!(hit_after.len(), 1);
}

#[test]
fn crit_04_query_plans_use_indexes_without_table_scan_and_history_repairs_reactions_on_writer() {
    let dir = TempDir::new("crit04-eqp-and-reactions-repair");
    let db = Db::open(&dir.0).expect("open db");
    db.run_pragma_optimize();

    let plans = db
        .with_read(|conn| {
            let queries = [
                "EXPLAIN QUERY PLAN SELECT content FROM messages WHERE thread_id = ?1 AND msg_type = 'chat.delete'",
                "EXPLAIN QUERY PLAN SELECT id FROM messages WHERE msg_id = ?1",
                "EXPLAIN QUERY PLAN SELECT id FROM messages WHERE cli_msg_id = ?1",
                "EXPLAIN QUERY PLAN SELECT rowid, action_id FROM reaction_actions WHERE msg_id = ?1",
                "EXPLAIN QUERY PLAN SELECT rowid, action_id FROM reaction_actions WHERE cli_msg_id = ?1",
            ];
            let mut out = Vec::new();
            for sql in queries {
                let mut st = conn.prepare(sql).unwrap();
                let detail: Vec<String> = st
                    .query_map(rusqlite::params!["probe_id"], |r| r.get::<_, String>(3))
                    .unwrap()
                    .flatten()
                    .collect();
                out.push((sql.to_string(), detail.join(" | ")));
            }
            out
        })
        .unwrap();

    for (sql, plan) in &plans {
        assert!(
            !plan.contains("SCAN messages") && !plan.contains("SCAN reaction_actions"),
            "full scan: {sql} => {plan}"
        );
        assert!(
            plan.contains("SEARCH") && plan.contains("USING"),
            "missing index: {sql} => {plan}"
        );
    }

    assert!(db.apply_reaction_ids_action(
        "m_early_react",
        "c_early_react",
        "9001",
        "/-heart",
        "u_friend",
        false,
    ));
    let sync_rows = vec![SyncMsgRow {
        direction: "them".into(),
        sender: "Bạn".into(),
        sender_uid: "u_friend".into(),
        text: "Tin nhận tim sớm".into(),
        ts: 55_000,
        msg_id: Some("m_early_react".into()),
        cli_msg_id: Some("c_early_react".into()),
        msg_type: "webchat".into(),
        ..Default::default()
    }];
    assert_eq!(db.save_sync_partition_batch("t_react", &sync_rows, None), 1);

    let hist = db.history("t_react", None, None, 10).expect("history");
    assert_eq!(hist.len(), 1);
    assert_eq!(
        hist[0].reactions.get("/-heart").map(Vec::as_slice),
        Some(&["u_friend".to_string()][..])
    );

    let global_reacts = db
        .filter_message_rows_global("reactions", "me_uid", "Tôi", 10)
        .expect("filter reactions");
    assert_eq!(global_reacts.len(), 1);
    assert_eq!(global_reacts[0].msg_id, "m_early_react");
}

#[test]
fn crit_05_hidden_pin_conversations_never_leak_in_global_queries_and_fail_closed_pin_check() {
    let dir = TempDir::new("crit05-hidden-pin-isolation");
    let db = Db::open_for_account(&dir.0, "u_me").expect("open for account");

    db.remember_conversation("t_pub", "Nhóm Công Khai", "", "group");
    db.remember_conversation("t_pin", "Hội Thoại Bí Mật", "", "user");
    db.set_conversation_flags("t_pin", Some(true), None, None, None);
    db.set_conversation_pin("t_pin", Some("2580"));

    assert_eq!(db.is_conversation_hidden("t_pin"), Ok(true));
    assert_eq!(db.is_conversation_hidden("t_pub"), Ok(false));
    assert!(
        db.verify_conversation_pin_status("t_pin")
            .unwrap()
            .is_some()
    );
    assert!(
        db.verify_conversation_pin_status("t_pub")
            .unwrap()
            .is_none()
    );

    let mention_json = r#"{"mentions":[{"uid":"u_me","pos":5,"len":4}]}"#;
    for (tid, pfx) in [("t_pub", "pub"), ("t_pin", "pin")] {
        let rec_id = format!("{pfx}_rec");
        db.cache_message(&CacheMessage {
            thread_id: tid,
            direction: "them",
            sender: "An",
            text: "Khóa bí mật dự án Alpha",
            ts: 1_000,
            msg_id: Some(&rec_id),
            msg_type: "webchat",
            ..Default::default()
        });
        db.recall_messages_by_ids(&[rec_id]);

        let hid_id = format!("{pfx}_hid");
        db.cache_message(&CacheMessage {
            thread_id: tid,
            direction: "them",
            sender: "An",
            text: "Tin ẩn lẻ",
            ts: 2_000,
            msg_id: Some(&hid_id),
            msg_type: "webchat",
            ..Default::default()
        });
        db.set_message_hidden(tid, &hid_id, "", 2_000, true)
            .unwrap();

        let search_id = format!("{pfx}_search");
        db.cache_message(&CacheMessage {
            thread_id: tid,
            direction: "them",
            sender: "An",
            text: "Tài liệu mật mã học @NgườiDùng",
            ts: 3_000,
            msg_id: Some(&search_id),
            msg_type: "webchat",
            content: mention_json,
            ..Default::default()
        });
        db.apply_reaction(&search_id, "/-heart", "u2", false);

        let _ = db.insert_local_todo(&format!(" Việc cần làm {pfx}"), 9_000, tid);
    }

    let (recalled_items, recalled_total) = db.list_recalled_message_rows_page(None, 50);
    assert_eq!(recalled_total, 1);
    assert_eq!(recalled_items.len(), 1);
    assert_eq!(recalled_items[0].thread_id, "t_pub");

    let hidden_items = db.list_hidden_or_trashed_rows(50);
    assert_eq!(hidden_items.len(), 1);
    assert_eq!(hidden_items[0].thread_id, "t_pub");

    let search_hits = db.search_message_rows(None, "mật mã học", 50).unwrap();
    assert_eq!(search_hits.len(), 1);
    assert_eq!(search_hits[0].thread_id, "t_pub");

    let mention_hits = db
        .filter_message_rows_global("mentions", "u_me", "KhácTên", 50)
        .unwrap();
    assert_eq!(mention_hits.len(), 1);
    assert_eq!(mention_hits[0].thread_id, "t_pub");

    let react_hits = db
        .filter_message_rows_global("reactions", "u_me", "KhácTên", 50)
        .unwrap();
    assert_eq!(react_hits.len(), 1);
    assert_eq!(react_hits[0].thread_id, "t_pub");

    let events = db.recent_activity_events_with_lang("TênKhôngKhớpText", 50, Lang::Vi);
    assert!(events.iter().all(|e| e.thread_id != "t_pin"));
    assert!(
        events
            .iter()
            .any(|e| e.kind == "activity" && e.thread_id == "t_pub")
    );
}

#[test]
fn crit_06_and_med_02_sync_respects_tombstones_preserves_antirecall_and_blocks_late_undo_overwrite()
{
    let dir = TempDir::new("crit06-med02-sync-recall-delete");
    let db = Db::open(&dir.0).expect("open db");

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        text: "Tin gửi lạc quan",
        ts: 1_000,
        msg_id: Some("0"),
        cli_msg_id: Some("cli_opt_1"),
        msg_type: "webchat",
        ..Default::default()
    }));
    let backfill_batch = vec![SyncMsgRow {
        direction: "me".into(),
        sender: String::new(),
        sender_uid: "999001".into(),
        text: "Tin gửi lạc quan".into(),
        ts: 1_005,
        msg_id: Some("srv_mid_opt_1".into()),
        cli_msg_id: Some("cli_opt_1".into()),
        msg_type: "webchat".into(),
        ..Default::default()
    }];
    assert_eq!(db.save_sync_partition_batch("t1", &backfill_batch, None), 0);
    let h1 = db.history("t1", None, None, 10).unwrap();
    assert_eq!(h1.len(), 1);
    assert_eq!(h1[0].msg_id, "srv_mid_opt_1");

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "Nội dung gốc dài hơn ba mươi mốt byte trước khi thu hồi",
        ts: 2_000,
        msg_id: Some("m_undo_1"),
        cli_msg_id: Some("c_undo_1"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert_eq!(db.recall_messages_by_ids(&["m_undo_1".to_string()]), 1);
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "Nội dung gốc dài hơn ba mươi mốt byte đến trễ từ hàng đợi mạng WS",
        ts: 2_000,
        msg_id: Some("m_undo_1"),
        cli_msg_id: Some("c_undo_1"),
        msg_type: "webchat",
        ..Default::default()
    }));
    let h2 = db.history("t1", None, None, 10).unwrap();
    let u1 = h2.iter().find(|r| r.msg_id == "m_undo_1").unwrap();
    assert_eq!(u1.msg_type, "chat.undo");
    assert_eq!(u1.text, "Tin nhắn đã được thu hồi");
    assert!(u1.content.contains("trước khi thu hồi"));

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "Tin nhắn đã được thu hồi",
        ts: 3_000,
        msg_id: Some("m_undo_first"),
        cli_msg_id: Some("c_undo_first"),
        msg_type: "chat.undo",
        content: r#"{"recalled":true}"#,
        ..Default::default()
    }));
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "Tin gốc bí mật dài hơn 31 byte đến sau gói thu hồi",
        ts: 3_000,
        msg_id: Some("m_undo_first"),
        cli_msg_id: Some("c_undo_first"),
        msg_type: "webchat",
        ..Default::default()
    }));
    let h3 = db.history("t1", None, None, 10).unwrap();
    let u2 = h3.iter().find(|r| r.msg_id == "m_undo_first").unwrap();
    assert_eq!(u2.msg_type, "chat.undo");
    assert_eq!(u2.text, "Tin nhắn đã được thu hồi");
    assert!(u2.content.contains("đến sau gói thu hồi"));

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t2",
        direction: "them",
        sender: "Bình",
        text: "Tin đã xoá cục bộ",
        ts: 1_000,
        msg_id: Some("m_tomb"),
        cli_msg_id: Some("c_tomb"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert_eq!(db.delete_messages_by_ids(&["m_tomb".to_string()]), 1);

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t2",
        direction: "them",
        sender: "Bình",
        text: "Tin sẽ bị sync xoá",
        ts: 2_000,
        msg_id: Some("m_to_del"),
        cli_msg_id: Some("c_to_del"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t2",
        direction: "them",
        sender: "Bình",
        text: "Tin cũ trong DB sẽ bị sync thu hồi",
        ts: 3_000,
        msg_id: Some("m_db_rec"),
        cli_msg_id: Some("c_db_rec"),
        msg_type: "webchat",
        ..Default::default()
    }));
    db.apply_reaction("m_db_rec", "/-heart", "u1", false);

    let batch = vec![
        SyncMsgRow {
            direction: "them".into(),
            sender: "Bình".into(),
            text: "Tin đã xoá cục bộ".into(),
            ts: 1_000,
            msg_id: Some("m_tomb".into()),
            cli_msg_id: Some("c_tomb".into()),
            msg_type: "webchat".into(),
            ..Default::default()
        },
        SyncMsgRow {
            direction: "them".into(),
            sender: "Bình".into(),
            text: "Tin cùng batch bị thu hồi".into(),
            ts: 4_000,
            msg_id: Some("m_batch_rec".into()),
            cli_msg_id: Some("c_batch_rec".into()),
            msg_type: "webchat".into(),
            ..Default::default()
        },
        SyncMsgRow {
            direction: "them".into(),
            sender: "Bình".into(),
            text: "Tin nhắn đã được thu hồi".into(),
            ts: 4_500,
            msg_id: Some("m_undo_notice".into()),
            msg_type: "chat.undo".into(),
            recall_ids: vec!["m_db_rec".into(), "m_batch_rec".into()],
            ..Default::default()
        },
        SyncMsgRow {
            direction: "them".into(),
            sender: "Bình".into(),
            ts: 5_000,
            msg_id: Some("m_del_notice".into()),
            msg_type: "chat.delete".into(),
            delete_ids: vec!["m_to_del".into()],
            ..Default::default()
        },
    ];
    db.save_sync_partition_batch("t2", &batch, None);

    let h_t2 = db.history("t2", None, None, 20).unwrap();
    assert_eq!(h_t2.len(), 2);
    for item in &h_t2 {
        assert_eq!(item.msg_type, "chat.undo");
        assert_eq!(item.text, "Tin nhắn đã được thu hồi");
        assert!(item.reactions.is_empty());
        assert!(item.content.contains("\"orig_text\""));
    }
    let non_null_reactions: i64 = db
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE thread_id = 't2' AND reactions IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(non_null_reactions, 0);
    assert!(db.is_message_deleted("t2", Some("m_to_del"), None, 2_000));
}
