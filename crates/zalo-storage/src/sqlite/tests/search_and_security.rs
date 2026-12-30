//! Vietnamese FTS5 search, global filters, account isolation, tombstones, and SQLCipher encryption tests.

use crate::sqlite::connection::is_plaintext_sqlite_file;
use crate::sqlite::testutil::TempDir;
use crate::sqlite::{CacheMessage, Db};
use crate::vault;

#[test]
fn search_messages_vietnamese_case_insensitive_and_respects_deleted() {
    let dir = TempDir::new("search-vi");
    let db = Db::open(&dir.0).expect("open db");
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "peer",
        sender: "An",
        text: "Họp ĐẦU TUẦN lúc 9h",
        ts: 1000,
        msg_id: Some("m1"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        text: "Đã nhận đơn hàng",
        ts: 2000,
        msg_id: Some("m2"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "peer",
        sender: "An",
        text: "Tin bị xoá có đầu tuần",
        ts: 3000,
        msg_id: Some("m3"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "peer",
        sender: "An",
        ts: 3500,
        msg_id: Some("del1"),
        msg_type: "chat.delete",
        content: "[{\"globalDelMsgId\":\"m3\"}]",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t2",
        direction: "peer",
        sender: "Bình",
        text: "Đầu tuần vui vẻ",
        ts: 4000,
        msg_id: Some("m4"),
        msg_type: "webchat",
        ..Default::default()
    });

    let in_t1 = db
        .search_message_rows(Some("t1"), "đầu tuần", 20)
        .expect("search t1");
    assert_eq!(in_t1.len(), 1);
    assert_eq!(in_t1[0].msg_id, "m1");

    let global = db
        .search_message_rows(None, "ĐẦU TUẦN", 20)
        .expect("search global");
    assert_eq!(global.len(), 2);
    assert_eq!(global[0].msg_id, "m4");
    assert_eq!(global[1].msg_id, "m1");
}

#[test]
fn filter_messages_global_finds_mentions_and_reactions() {
    let dir = TempDir::new("filter-global");
    let db = Db::open(&dir.0).expect("open db");
    db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "An",
        text: "Chào @Tuấn vào họp nhé",
        content: r#"{"mentions":[{"uid":"999","pos":5,"len":5}]}"#,
        ts: 1000,
        msg_id: Some("m1"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "g2",
        direction: "them",
        sender: "Bình",
        text: "Thông báo @All gấp",
        content: r#"{"mentions":[{"uid":"-1","pos":10,"len":4}]}"#,
        ts: 2000,
        msg_id: Some("m2"),
        msg_type: "webchat",
        ..Default::default()
    });
    // Negative cases: email address containing `@all` and another person with the same display
    // name must NEVER be treated as mentions of UID "999".
    db.cache_message(&CacheMessage {
        thread_id: "g3",
        direction: "them",
        sender: "Dũng",
        text: "Please email support@all.example.com about @All",
        content: r#"{"text":"Please email support@all.example.com"}"#,
        ts: 2100,
        msg_id: Some("m_email_false"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "g4",
        direction: "them",
        sender: "Em",
        text: "Chào @Tuấn khác nhé",
        content: r#"{"mentions":[{"uid":"888","pos":5,"len":5}]}"#,
        ts: 2200,
        msg_id: Some("m_same_name_other_uid"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "peer",
        sender: "Chi",
        text: "Tin thường có tim",
        ts: 3000,
        msg_id: Some("m3"),
        msg_type: "webchat",
        ..Default::default()
    });
    assert!(db.apply_reaction("m3", "❤️", "u1", false));

    let mentions = db
        .filter_message_rows_global("mentions", "999", "Tuấn", 20)
        .expect("mentions");
    assert_eq!(mentions.len(), 2);
    assert_eq!(mentions[0].msg_id, "m2");
    assert_eq!(mentions[1].msg_id, "m1");

    let unread_ids: Vec<String> = ["g1", "g2", "g3", "g4"]
        .into_iter()
        .map(String::from)
        .collect();
    let unread_mentions = db.unread_mention_thread_ids("999", &unread_ids);
    assert!(unread_mentions.contains("g1"));
    assert!(unread_mentions.contains("g2"));
    assert!(!unread_mentions.contains("g3"));
    assert!(!unread_mentions.contains("g4"));

    let reacts = db
        .filter_message_rows_global("reactions", "999", "Tuấn", 20)
        .expect("reactions");
    assert_eq!(reacts.len(), 1);
    assert_eq!(reacts[0].msg_id, "m3");
}

#[test]
fn switch_account_isolates_history_and_backs_up_untagged_legacy_db() {
    let dir = TempDir::new("acct-isolation");
    {
        let legacy = Db::open(&dir.0).expect("open legacy");
        legacy.cache_message(&CacheMessage {
            thread_id: "old_t",
            direction: "them",
            sender: "Old",
            text: "Tin cũ",
            ts: 1000,
            msg_id: Some("m0"),
            msg_type: "webchat",
            ..Default::default()
        });
        legacy.set_setting("sync_ik", "old-ik");
    }
    let db = Db::open_for_account(&dir.0, "1001").expect("open acct 1001");
    assert_eq!(db.message_count(), 0);
    assert!(db.setting("sync_ik").is_none());
    assert_eq!(db.setting("account_uid").as_deref(), Some("1001"));
    assert!(dir.0.join("zaly.legacy.db.bak").exists());

    db.cache_message(&CacheMessage {
        thread_id: "t_a",
        direction: "me",
        text: "Xin chào A",
        ts: 2000,
        msg_id: Some("m1"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.remember_user("u_a", "Bạn A");
    db.switch_account(&dir.0, "2002").expect("switch to 2002");
    assert_eq!(db.message_count(), 0);
    assert!(db.user_names().is_empty());
    assert_eq!(db.setting("account_uid").as_deref(), Some("2002"));

    db.cache_message(&CacheMessage {
        thread_id: "t_b",
        direction: "them",
        sender: "B",
        text: "Tin B",
        ts: 3000,
        msg_id: Some("m2"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.switch_to_empty().expect("switch empty");
    assert_eq!(db.message_count(), 0);

    db.switch_account(&dir.0, "1001").expect("switch back 1001");
    assert_eq!(db.message_count(), 1);
    let h = db.history("t_a", None, None, 10).unwrap();
    assert_eq!(h.len(), 1);
    assert_eq!(h[0].text, "Xin chào A");
    assert!(db.history("t_b", None, None, 10).unwrap().is_empty());
}

#[test]
fn wipe_all_clears_user_names_and_local_todos_and_sync_pins() {
    let dir = TempDir::new("wipe-and-pins");
    let db = Db::open(&dir.0).expect("open");
    db.remember_user("u1", "An");
    db.remember_conversation("u1", "An", "", "user");
    db.remember_conversation("u2", "Bình", "", "user");
    db.set_conversation_flags("u1", None, None, Some(true), None);
    db.sync_pinned_flags(&["u2".to_string()]);
    let convs = db.conversations();
    assert!(!convs.iter().find(|c| c.id == "u1").unwrap().pinned);
    assert!(convs.iter().find(|c| c.id == "u2").unwrap().pinned);

    db.wipe_all().expect("wipe");
    assert!(db.user_names().is_empty());
    assert!(db.conversations().is_empty());
}

#[test]
fn cache_message_backfills_empty_or_raw_uid_sender_on_duplicate_msg_id() {
    let dir = TempDir::new("db-backfill-sender");
    let db = Db::open(&dir.0.join("z.db")).unwrap();
    assert!(db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        text: "Chào nhóm",
        ts: 1000,
        msg_id: Some("m100"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "223610310184261264",
        text: "Chào nhóm",
        ts: 1000,
        msg_id: Some("m100"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "Nguyễn Văn A",
        text: "Chào nhóm",
        ts: 1000,
        msg_id: Some("m100"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "223610310184261264",
        text: "Chào nhóm",
        ts: 1000,
        msg_id: Some("m100"),
        msg_type: "webchat",
        ..Default::default()
    }));

    let hist = db.history("g1", None, None, 10).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].sender, "Nguyễn Văn A");
}

#[test]
fn deleted_message_tombstone_blocks_resurrection_across_reopen() {
    let dir = TempDir::new("db-delete-tombstone");
    {
        let db = Db::open(&dir.0).unwrap();
        assert!(db.cache_message(&CacheMessage {
            thread_id: "cloud1",
            direction: "me",
            text: "file.txt",
            ts: 1000,
            msg_id: Some("m1"),
            cli_msg_id: Some("c1"),
            msg_type: "share.file",
            ..Default::default()
        }));
        assert!(db.cache_message(&CacheMessage {
            thread_id: "cloud1",
            direction: "me",
            text: "secret-del",
            ts: 2000,
            msg_id: Some("m2"),
            cli_msg_id: Some("c2"),
            msg_type: "webchat",
            ..Default::default()
        }));
        assert_eq!(db.delete_messages_by_ids(&["m2".to_string()]), 1);
        assert!(db.is_message_deleted("cloud1", Some("m2"), None, 2000));
        assert!(db.is_message_deleted("cloud1", None, Some("c2"), 0));
        // Deleting an ID-bearing message must NOT emit a `ts:{tid}:{ts}` tombstone that masks same-ms siblings.
        assert!(!db.is_message_deleted("cloud1", None, None, 2000));
        assert!(!db.cache_message(&CacheMessage {
            thread_id: "cloud1",
            direction: "me",
            text: "secret-del",
            ts: 2000,
            msg_id: Some("m2"),
            cli_msg_id: Some("c2"),
            msg_type: "webchat",
            ..Default::default()
        }));
        assert!(!db.cache_message(&CacheMessage {
            thread_id: "cloud1",
            direction: "me",
            text: "secret-del",
            ts: 2000,
            cli_msg_id: Some("c2"),
            msg_type: "webchat",
            ..Default::default()
        }));
        assert!(db.cache_message(&CacheMessage {
            thread_id: "cloud1",
            direction: "me",
            text: "same-ms-sibling",
            ts: 2000,
            msg_id: Some("m2_sib"),
            cli_msg_id: Some("c2_sib"),
            msg_type: "webchat",
            ..Default::default()
        }));
    }
    let db2 = Db::open(&dir.0).unwrap();
    assert!(db2.is_message_deleted("cloud1", Some("m2"), None, 2000));
    assert!(db2.is_message_deleted("cloud1", None, Some("c2"), 0));
    assert!(!db2.is_message_deleted("cloud1", None, None, 2000));
    assert!(!db2.cache_message(&CacheMessage {
        thread_id: "cloud1",
        direction: "me",
        text: "secret-del",
        ts: 2000,
        msg_id: Some("m2"),
        cli_msg_id: Some("c2"),
        msg_type: "webchat",
        ..Default::default()
    }));
    let hist = db2.history("cloud1", None, None, 10).unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].text, "file.txt");
    assert_eq!(hist[1].text, "same-ms-sibling");
}

#[test]
fn sqlcipher_migrates_plaintext_db_and_encrypts_at_rest() {
    let dir = TempDir::new("db-sqlcipher-migrate");
    let db_file = dir.0.join("zaly.db");
    let secret_msg = "Tin nhan bi mat phai ma hoa AES256 SQLCipher 998877";
    {
        let plain_db = Db::open(&dir.0).unwrap();
        assert!(plain_db.cache_message(&CacheMessage {
            thread_id: "u1",
            direction: "me",
            sender: "Tuấn",
            text: secret_msg,
            ts: 1796800000000,
            msg_id: Some("m_sec_1"),
            cli_msg_id: Some("c_sec_1"),
            msg_type: "webchat",
            ..Default::default()
        }));
        plain_db.set_conversation_pin("u1", Some("2468"));
    }
    assert!(is_plaintext_sqlite_file(&db_file));

    let key_hex = vault::derive_db_key_hex(&[0x55u8; 32], "u1");
    {
        let enc_db = Db::open_with_key(&dir.0, Some(&key_hex)).unwrap();
        let hist = enc_db.history("u1", None, None, 10).unwrap();
        assert_eq!(hist.len(), 1);
        assert_eq!(hist[0].text, secret_msg);
        let previews = enc_db.latest_previews_batch(&["u1".to_string()]);
        assert_eq!(previews.get("u1").map(|p| p.1.as_str()), Some(secret_msg));
        let (salt, hash) = enc_db.conversation_pin("u1").expect("pin exists");
        assert!(hash.starts_with("$argon2id$v=19$"));
        assert_eq!(vault::verify_pin_hash(&salt, &hash, "2468"), (true, false));
    }

    assert!(!is_plaintext_sqlite_file(&db_file));
    let raw_bytes = std::fs::read(&db_file).unwrap();
    assert!(
        !raw_bytes
            .windows(secret_msg.len())
            .any(|w| w == secret_msg.as_bytes())
    );
    assert!(Db::open_with_key(&dir.0, None).is_err());

    let enc_db2 = Db::open_with_key(&dir.0, Some(&key_hex)).unwrap();
    let hist2 = enc_db2.history("u1", None, None, 10).unwrap();
    assert_eq!(hist2.len(), 1);
    assert_eq!(hist2[0].text, secret_msg);
}

#[test]
fn fts5_search_matches_vietnamese_with_and_without_diacritics_and_history_around_jumps_deep() {
    let dir = TempDir::new("db-fts5-and-around");
    let db = Db::open(&dir.0).unwrap();
    for i in 1..=120i64 {
        let txt = if i == 5 {
            "Báo cáo tài chính quý 4 cần gửi gấp cho sếp".to_string()
        } else {
            format!("Tin nhắn thường số {i}")
        };
        assert!(db.cache_message(&CacheMessage {
            thread_id: "t_deep",
            direction: "them",
            sender: "An",
            text: &txt,
            ts: i * 1000,
            msg_id: Some(&format!("m{i}")),
            cli_msg_id: Some(&format!("c{i}")),
            msg_type: "webchat",
            ..Default::default()
        }));
    }
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_other_group",
        direction: "them",
        sender: "Bình",
        text: "Báo cáo khác ở nhóm khác @An",
        content: r#"{"mentions":[{"uid":"u1","pos":25,"len":3}]}"#,
        ts: 125_000,
        msg_id: Some("m_other"),
        cli_msg_id: Some("c_other"),
        msg_type: "webchat",
        ..Default::default()
    }));

    let hits_no_accent = db
        .search_message_rows(None, "bao cao tai chinh", 20)
        .unwrap();
    assert_eq!(hits_no_accent.len(), 1);
    assert_eq!(hits_no_accent[0].ts, 5000);

    let hits_accent = db
        .search_message_rows(Some("t_deep"), "Báo cáo", 20)
        .unwrap();
    assert_eq!(hits_accent.len(), 1);
    assert_eq!(hits_accent[0].msg_id, "m5");

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_deep",
        direction: "them",
        sender: "An",
        text: "Gọi chị 2 đi ăn tối nha",
        ts: 130_000,
        msg_id: Some("m_chi2"),
        cli_msg_id: Some("c_chi2"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_deep",
        direction: "them",
        sender: "An",
        text: "Hôm nay chính thức triển khai ngày 20/12/2026",
        ts: 131_000,
        msg_id: Some("m_chinh20"),
        cli_msg_id: Some("c_chinh20"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_deep",
        direction: "them",
        sender: "An",
        text: "Chỉ 2 người đi thôi",
        ts: 132_000,
        msg_id: Some("m_chi_hoi2"),
        cli_msg_id: Some("c_chi_hoi2"),
        msg_type: "webchat",
        ..Default::default()
    }));
    let exact_chi2 = db.search_message_rows(None, "chị 2", 20).unwrap();
    assert_eq!(exact_chi2.len(), 1);
    assert_eq!(exact_chi2[0].msg_id, "m_chi2");

    let unaccented_chi2 = db.search_message_rows(None, "chi 2", 20).unwrap();
    assert_eq!(unaccented_chi2.len(), 2);

    let hits_both = db.search_message_rows(None, "Báo cáo", 20).unwrap();
    assert_eq!(hits_both.len(), 2);
    assert_eq!(hits_both[0].msg_id, "m_other");

    db.set_message_hidden("t_deep", "m10", "", 10_000, true)
        .unwrap();
    let hidden_list = db.list_hidden_or_trashed_rows(50);
    assert_eq!(hidden_list.len(), 1);
    assert_eq!(hidden_list[0].msg_id, "m10");

    let mentions = db
        .filter_message_rows_global("mentions", "u1", "An", 20)
        .unwrap();
    assert_eq!(mentions.len(), 1);
    assert_eq!(mentions[0].msg_id, "m_other");

    let plan_summary = db
        .with_read(|conn| {
            let mut plans = Vec::new();
            for sql in [
                "EXPLAIN QUERY PLAN SELECT id FROM messages WHERE hidden = 1 ORDER BY ts DESC LIMIT 10",
                "EXPLAIN QUERY PLAN SELECT id FROM messages WHERE trashed = 1 ORDER BY ts DESC LIMIT 10",
                "EXPLAIN QUERY PLAN SELECT id FROM messages WHERE msg_type IN ('chat.undo', 'recall') ORDER BY ts DESC LIMIT 10",
                "EXPLAIN QUERY PLAN SELECT id FROM messages WHERE reactions IS NOT NULL AND length(reactions) > 2 ORDER BY ts DESC LIMIT 10",
                "EXPLAIN QUERY PLAN SELECT id FROM messages WHERE instr(text, '@') > 0 ORDER BY ts DESC LIMIT 10",
                "EXPLAIN QUERY PLAN SELECT rowid FROM messages_fts WHERE messages_fts MATCH 'thread_id:\"t_deep\" AND text:(\"bao\"*)' ORDER BY rowid DESC LIMIT 50",
            ] {
                let mut st = conn.prepare(sql).unwrap();
                let detail: Vec<String> = st
                    .query_map([], |r| r.get::<_, String>(3))
                    .unwrap()
                    .flatten()
                    .collect();
                plans.push(detail.join(" | "));
            }
            plans
        })
        .unwrap();
    for p in &plan_summary {
        assert!(
            p.contains("USING")
                || p.contains("SEARCH")
                || p.contains("SCAN messages_fts VIRTUAL TABLE"),
            "query plan must use partial index or FTS5 virtual table: {p}"
        );
    }

    let (win, has_older, has_newer) = db.history_around("t_deep", 5000, 3, 4).unwrap();
    assert!(has_older);
    assert!(has_newer);
    assert_eq!(win.len(), 7);
    assert_eq!(win[0].ts, 3000);
    assert_eq!(win[2].ts, 5000);
    assert_eq!(win[6].ts, 9000);
}
