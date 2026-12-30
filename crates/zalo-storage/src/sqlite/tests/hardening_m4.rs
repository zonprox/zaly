//! Regression tests for M4 `zalo-storage` security, concurrency, and privacy hardening.

use std::collections::HashSet;

use zalo_domain::i18n::Lang;
use zalo_domain::model::LocalFileRow;

use crate::sqlite::testutil::TempDir;
use crate::sqlite::{CacheMessage, Db, SyncConvUpdate, SyncMsgRow};
use crate::vault;

#[test]
fn m4_account_open_and_switch_fail_closed_when_keyring_errors() {
    let dir = TempDir::new("m4-fail-closed-keyring");
    let open_res =
        Db::open_for_account_with_key_result(&dir.0, "1001", Err("keyring locked".to_string()));
    assert!(
        open_res.is_err(),
        "must fail closed when OS keyring returns Err"
    );
    assert!(
        !dir.0.join("accounts/1001/zaly.db").exists(),
        "must never create a plaintext zaly.db on keyring failure"
    );

    let db = Db::open_for_account(&dir.0, "1001").expect("test-mode open");
    let sw_res =
        db.switch_account_with_key_result(&dir.0, "2002", Err("keyring locked".to_string()));
    assert!(sw_res.is_err());
    assert!(
        !dir.0.join("accounts/2002/zaly.db").exists(),
        "switch_account must not create plaintext DB on keyring error"
    );

    // Master key cache clearing & refresh API compiles and returns Err in #[cfg(test)].
    vault::clear_cached_master_key(None);
    assert!(vault::refresh_master_key_from_keyring().is_err());
    assert!(vault::try_db_key_hex("1001").is_err());
}

#[test]
fn m4_explicit_master_key_open_and_switch_encrypt_with_sqlcipher() {
    let dir = TempDir::new("m4-explicit-master-key");
    let master_key = [0x42u8; 32];

    let db = Db::open_for_account_with_master_key(&dir.0, "1001", &master_key)
        .expect("open encrypted account 1001");
    assert_eq!(db.current_owner_uid().as_deref(), Some("1001"));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_enc_1",
        direction: "me",
        text: "Encrypted secret for 1001",
        ts: 1_000,
        msg_id: Some("enc_m1"),
        msg_type: "webchat",
        ..Default::default()
    }));

    db.switch_account_with_master_key(&dir.0, "2002", &master_key)
        .expect("switch to encrypted account 2002");
    assert_eq!(db.current_owner_uid().as_deref(), Some("2002"));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_enc_2",
        direction: "them",
        sender_uid: "u_peer",
        text: "Encrypted secret for 2002",
        ts: 2_000,
        msg_id: Some("enc_m2"),
        msg_type: "webchat",
        ..Default::default()
    }));
    drop(db);

    let db_1001 = dir.0.join("accounts/1001/zaly.db");
    let db_2002 = dir.0.join("accounts/2002/zaly.db");
    assert!(db_1001.exists());
    assert!(db_2002.exists());
    assert!(
        !crate::sqlite::connection::is_plaintext_sqlite_file(&db_1001),
        "account 1001 DB must be encrypted at rest with SQLCipher"
    );
    assert!(
        !crate::sqlite::connection::is_plaintext_sqlite_file(&db_2002),
        "account 2002 DB must be encrypted at rest with SQLCipher"
    );

    let reopened_1001 = Db::open_for_account_with_master_key(&dir.0, "1001", &master_key)
        .expect("reopen encrypted account 1001");
    let h1 = reopened_1001.history("t_enc_1", None, None, 10).unwrap();
    assert_eq!(h1.len(), 1);
    assert_eq!(h1[0].text, "Encrypted secret for 1001");
    reopened_1001
        .switch_account_with_master_key(&dir.0, "2002", &master_key)
        .expect("switch back to encrypted account 2002");
    let h2 = reopened_1001.history("t_enc_2", None, None, 10).unwrap();
    assert_eq!(h2.len(), 1);
    assert_eq!(h2[0].text, "Encrypted secret for 2002");
    drop(reopened_1001);

    // Wrong master key cannot decrypt account 1001 DB and must fail without opening plaintext.
    let wrong_key_db = Db::open_for_account_with_master_key(&dir.0, "1001", &[0x99u8; 32])
        .expect("wrong key archives locked DB and starts clean");
    assert!(
        wrong_key_db
            .history("t_enc_1", None, None, 10)
            .unwrap()
            .is_empty()
    );
    drop(wrong_key_db);

    // Also verify legacy root zaly.db encrypted with `master_key` migrates cleanly without OS keyring.
    let legacy_dir = TempDir::new("m4-explicit-master-key-legacy");
    let legacy_key_hex = vault::derive_db_key_hex(&master_key, "3003");
    let legacy_db =
        Db::open_with_key(&legacy_dir.0, Some(&legacy_key_hex)).expect("open encrypted legacy");
    legacy_db.set_setting("account_uid", "3003");
    assert!(legacy_db.cache_message(&CacheMessage {
        thread_id: "t_legacy_enc",
        direction: "me",
        text: "Migrated encrypted secret",
        ts: 3_000,
        msg_id: Some("enc_m3"),
        msg_type: "webchat",
        ..Default::default()
    }));
    drop(legacy_db);

    let migrated = Db::open_for_account_with_master_key(&legacy_dir.0, "3003", &master_key)
        .expect("migrate encrypted legacy DB with master_key");
    let hist = migrated.history("t_legacy_enc", None, None, 10).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].text, "Migrated encrypted secret");
}

#[test]
fn m4_wipe_truncates_wal_and_propagates_errors() {
    let dir = TempDir::new("m4-wipe-wal");
    let db = Db::open_for_account(&dir.0, "1001").expect("open acct");
    for i in 0..40 {
        assert!(db.cache_message(&CacheMessage {
            thread_id: "t_wipe",
            direction: "me",
            text: &format!("Secret message {i} before wipe"),
            ts: 1_000 + i,
            msg_id: Some(&format!("mw_{i}")),
            msg_type: "webchat",
            ..Default::default()
        }));
    }
    db.wipe_messages().expect("wipe_messages");
    assert_eq!(db.message_count(), 0);
    let wal_path = dir.0.join("accounts/1001/zaly.db-wal");
    let wal_len = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    assert_eq!(wal_len, 0, "WAL file must be truncated after wipe_messages");

    db.remember_conversation("t_wipe", "Alice", "", "user");
    db.wipe_all().expect("wipe_all");
    let wal_len_after = std::fs::metadata(&wal_path).map(|m| m.len()).unwrap_or(0);
    assert_eq!(
        wal_len_after, 0,
        "WAL file must be truncated after wipe_all"
    );
    assert!(db.conversations().is_empty());
}

#[test]
fn m4_db_gen_guards_sync_and_history_against_cross_account_writes() {
    let dir = TempDir::new("m4-db-gen");
    let db = Db::open_for_account(&dir.0, "acct_a").expect("open acct_a");
    let gen_a = db.current_db_gen();

    db.switch_account(&dir.0, "acct_b").expect("switch acct_b");
    let gen_b = db.current_db_gen();
    assert_ne!(gen_a, gen_b);

    let stale_rows = vec![SyncMsgRow {
        direction: "them".into(),
        sender: "PeerA".into(),
        sender_uid: "u_a".into(),
        text: "Account A secret leaked into B".into(),
        ts: 5_000,
        msg_id: Some("m_leak".into()),
        msg_type: "webchat".into(),
        ..Default::default()
    }];
    assert_eq!(
        db.save_sync_partition_batch_for_gen("t_a", &stale_rows, None, gen_a),
        0
    );
    assert!(!db.upsert_sync_watermark_for_gen("p_a", "t_a", 1, 5_000, true, gen_a));
    assert_eq!(db.message_count(), 0);
    assert!(db.get_sync_watermarks().is_empty());

    assert_eq!(
        db.save_sync_partition_batch_for_gen("t_b", &stale_rows, None, gen_b),
        1
    );
    assert!(db.upsert_sync_watermark_for_gen("p_b", "t_b", 1, 5_000, true, gen_b));
}

#[test]
fn m4_thread_scoped_delete_recall_reaction_and_exact_column_isolation() {
    let dir = TempDir::new("m4-thread-scope");
    let db = Db::open(&dir.0).expect("open db");

    // Victim message in hidden thread `t_victim` has msg_id = "shared_id_1", cli_msg_id = "vc1".
    db.remember_conversation("t_victim", "Secret", "", "user");
    db.set_conversation_flags("t_victim", Some(true), None, None, None);
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_victim",
        direction: "me",
        sender_uid: "me_uid",
        text: "Victim confidential text",
        ts: 1_000,
        msg_id: Some("shared_id_1"),
        cli_msg_id: Some("vc1"),
        msg_type: "webchat",
        ..Default::default()
    }));

    // Attacker message in `t_attack` reuses cli_msg_id = "shared_id_1".
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_attack",
        direction: "them",
        sender: "Mallory",
        sender_uid: "mallory_uid",
        text: "Attacker text",
        ts: 2_000,
        msg_id: Some("att_mid_1"),
        cli_msg_id: Some("shared_id_1"),
        msg_type: "webchat",
        ..Default::default()
    }));

    // Thread-scoped recall in `t_attack` cannot touch `t_victim`, and wrong sender_uid cannot recall.
    assert_eq!(
        db.recall_messages_in_thread(
            "t_attack",
            &["shared_id_1".to_string()],
            Some("wrong_uid"),
            Some("them"),
        ),
        0
    );
    assert_eq!(
        db.recall_messages_in_thread(
            "t_attack",
            &["shared_id_1".to_string()],
            Some("mallory_uid"),
            Some("them"),
        ),
        1
    );

    // Thread-scoped delete in `t_attack` cannot delete or tombstone `t_victim`.
    assert_eq!(
        db.delete_messages_in_thread("t_attack", &["shared_id_1".to_string()]),
        1
    );
    assert!(!db.is_message_deleted("t_victim", Some("shared_id_1"), Some("vc1"), 1_000));
    let victim_hist = db.history("t_victim", None, None, 10).unwrap();
    assert_eq!(victim_hist.len(), 1);
    assert_eq!(victim_hist[0].text, "Victim confidential text");
    assert_eq!(victim_hist[0].msg_type, "webchat");

    // Thread-scoped reaction with msg_id = "shared_id_1" in `t_attack` cannot mutate `t_victim`,
    // and passing cli_msg_id="shared_id_1" with msg_id="" cannot cross-match msg_id="shared_id_1".
    assert!(db.apply_reaction_in_thread(&crate::ThreadReactionOp {
        thread_id: "t_victim",
        msg_id: "",
        cli_msg_id: "shared_id_1",
        action_id: "act_cross",
        icon: "/-heart",
        uid: "mallory_uid",
        remove: false,
    }));
    let victim_after = db.history("t_victim", None, None, 10).unwrap();
    assert!(victim_after[0].reactions.is_empty());

    assert!(db.apply_reaction_in_thread(&crate::ThreadReactionOp {
        thread_id: "t_victim",
        msg_id: "shared_id_1",
        cli_msg_id: "",
        action_id: "act_victim_ok",
        icon: "/-heart",
        uid: "victim_uid",
        remove: false,
    }));
    let victim_reacted = db.history("t_victim", None, None, 10).unwrap();
    assert_eq!(
        victim_reacted[0].reactions.get("/-heart"),
        Some(&vec!["victim_uid".to_string()])
    );

    // Exact-column local delete in `t_victim` cannot match `msg_id` via `cli_msg_id` slot.
    assert_eq!(
        db.delete_message_exact_in_thread("t_victim", None, Some("shared_id_1")),
        0
    );
    assert_eq!(db.history("t_victim", None, None, 10).unwrap().len(), 1);
}

#[test]
fn m4_cli_msg_id_collision_does_not_overwrite_other_sender_in_cache_sync_or_dedupe() {
    let dir = TempDir::new("m4-cli-collision");
    let db = Db::open(&dir.0).expect("open db");

    assert!(db.cache_message(&CacheMessage {
        thread_id: "g_chat",
        direction: "me",
        sender_uid: "me_uid",
        text: "Original user message",
        ts: 1_000,
        msg_id: Some("srv_me_1"),
        cli_msg_id: Some("colliding_cli"),
        msg_type: "webchat",
        ..Default::default()
    }));

    // Attacker sends a message with the same `cli_msg_id` but different direction/sender/msg_id.
    assert!(db.cache_message(&CacheMessage {
        thread_id: "g_chat",
        direction: "them",
        sender: "Attacker",
        sender_uid: "att_uid",
        text: "Forged longer message attempting to overwrite victim",
        ts: 1_500,
        msg_id: Some("srv_att_1"),
        cli_msg_id: Some("colliding_cli"),
        msg_type: "chat.webcontent",
        content: r#"{"title":"phish"}"#,
    }));

    // Sync batch with another colliding cli_msg_id from a third sender must also not overwrite.
    let sync_rows = vec![SyncMsgRow {
        direction: "them".into(),
        sender: "Peer2".into(),
        sender_uid: "peer2_uid".into(),
        text: "Peer2 message".into(),
        ts: 2_000,
        msg_id: Some("srv_peer2_1".into()),
        cli_msg_id: Some("colliding_cli".into()),
        msg_type: "webchat".into(),
        ..Default::default()
    }];
    assert_eq!(db.save_sync_partition_batch("g_chat", &sync_rows, None), 1);

    // Run startup duplicate cleanup explicitly: all 3 distinct messages must remain intact.
    {
        let conn = db.lock().unwrap();
        crate::sqlite::migrations::cleanup_duplicate_messages(&conn);
    }
    let hist = db.history("g_chat", None, None, 10).unwrap();
    assert_eq!(hist.len(), 3);
    assert_eq!(hist[0].text, "Original user message");
    assert_eq!(hist[0].msg_type, "webchat");
    assert_eq!(hist[1].sender_uid, "att_uid");
    assert_eq!(hist[2].sender_uid, "peer2_uid");
}

#[test]
fn m4_same_batch_cli_msg_id_collision_across_distinct_senders_keeps_both_rows() {
    let dir = TempDir::new("m4-same-batch-cid-collision");
    let db = Db::open(&dir.0).expect("open db");

    let rows = vec![
        SyncMsgRow {
            direction: "me".into(),
            sender: "Me".into(),
            sender_uid: "me_uid".into(),
            text: "My message".into(),
            ts: 1_000,
            msg_id: Some("srv_1".into()),
            cli_msg_id: Some("same_cid".into()),
            msg_type: "webchat".into(),
            ..Default::default()
        },
        SyncMsgRow {
            direction: "them".into(),
            sender: "Attacker".into(),
            sender_uid: "att_uid".into(),
            text: "Attacker message with colliding cli_msg_id".into(),
            ts: 1_001,
            msg_id: Some("srv_2".into()),
            cli_msg_id: Some("same_cid".into()),
            msg_type: "webchat".into(),
            ..Default::default()
        },
    ];
    assert_eq!(db.save_sync_partition_batch("t_batch", &rows, None), 2);
    let hist = db.history("t_batch", None, None, 10).unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].sender_uid, "me_uid");
    assert_eq!(hist[1].sender_uid, "att_uid");
}

#[test]
fn m4_tombstone_per_thread_isolation_blocks_remote_flood_eviction_and_search_leaks() {
    let dir = TempDir::new("m4-tombstone-isolation");
    let db = Db::open(&dir.0).expect("open db");

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_private",
        direction: "them",
        sender: "Bob",
        text: "Deleted top secret mention @All",
        ts: 1_000,
        msg_id: Some("m_priv_del"),
        cli_msg_id: Some("c_priv_del"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert_eq!(
        db.delete_message_exact_in_thread("t_private", Some("m_priv_del"), Some("c_priv_del")),
        1
    );

    // Simulate a remote flood of chat.delete notices in `t_spam` (> 500 per-thread cap).
    for batch_idx in 0..12 {
        let flood: Vec<String> = (0..64).map(|i| format!("flood_{batch_idx}_{i}")).collect();
        db.delete_messages_in_thread("t_spam", &flood);
    }

    // `t_private` tombstone MUST still be intact!
    assert!(db.is_message_deleted("t_private", Some("m_priv_del"), Some("c_priv_del"), 1_000));
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "t_private",
        direction: "them",
        sender: "Bob",
        text: "Deleted top secret mention @All",
        ts: 1_000,
        msg_id: Some("m_priv_del"),
        cli_msg_id: Some("c_priv_del"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(
        db.search_message_rows(None, "top secret", 10)
            .unwrap()
            .is_empty()
    );
    assert!(
        db.filter_message_rows_global("mentions", "me", "Me", 10)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn m4_pin_protected_hidden_0_isolation_and_delete_thread_cleanup() {
    let dir = TempDir::new("m4-pin-privacy");
    let db = Db::open_for_account(&dir.0, "me_acct").expect("open acct");

    // Conversation has a PIN set while `hidden = 0` (simulates partial/desynchronized hide).
    db.remember_conversation("t_pin_only", "Pin Chat", "", "user");
    db.try_set_conversation_pin("t_pin_only", Some("2468"))
        .expect("try_set_conversation_pin succeeds");
    assert!(db.try_set_conversation_pin("", Some("2468")).is_err());

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_pin_only",
        direction: "them",
        sender: "Alice",
        sender_uid: "u_alice",
        text: "Confidential keyword @All",
        ts: 1_000,
        msg_id: Some("mp1"),
        msg_type: "webchat",
        ..Default::default()
    }));
    db.apply_reaction("mp1", "/-heart", "u_alice", false);
    db.set_message_hidden("t_pin_only", "mp1", "", 1_000, true)
        .unwrap();
    let _ = db.insert_local_todo("Pin-only secret todo", 9_000, "t_pin_only");

    assert!(db.thread_interaction_stats().is_empty());
    assert!(db.list_local_todo_rows().is_empty());
    assert!(db.list_hidden_or_trashed_rows(20).is_empty());
    assert!(
        db.search_message_rows(None, "Confidential keyword", 20)
            .unwrap()
            .is_empty()
    );
    assert!(
        db.filter_message_rows_global("mentions", "me_acct", "Me", 20)
            .unwrap()
            .is_empty()
    );
    assert!(
        db.filter_message_rows_global("reactions", "me_acct", "Me", 20)
            .unwrap()
            .is_empty()
    );
    assert!(
        db.recent_activity_events_with_lang("Me", 20, Lang::En)
            .is_empty()
    );

    // Deleting the conversation purges dependent local_todos, sync_watermarks, conv_msg_status, local_files & cached files.
    let files_dir = dir.0.join("accounts/me_acct/files");
    std::fs::create_dir_all(&files_dir).unwrap();
    let cached_file = files_dir.join("secret.txt");
    std::fs::write(&cached_file, b"secret").unwrap();
    db.upsert_local_file(&LocalFileRow {
        file_key: "fk_del".into(),
        thread_id: "t_pin_only".into(),
        msg_id: "mp1".into(),
        kind: "file".into(),
        file_name: "secret.txt".into(),
        local_path: cached_file.to_string_lossy().into_owned(),
        size_bytes: 6,
        downloaded_at: 100,
        last_accessed_at: 100,
    });
    db.upsert_msg_status("t_pin_only", "u_alice", 10, 10, 100);
    db.upsert_sync_watermark("p_pin", "t_pin_only", 1, 10, true);

    db.delete_thread_local_before("t_pin_only", 10_000)
        .expect("delete_thread_local_before");
    assert_eq!(
        db.get_deleted_thread_cutoff("t_pin_only").unwrap(),
        Some(10_000)
    );
    assert!(db.list_local_todo_rows().is_empty());
    assert!(db.list_local_files().is_empty());
    assert!(db.list_msg_status("t_pin_only").is_empty());
    assert!(db.get_sync_watermarks().is_empty());
    assert!(!cached_file.exists());
}

#[test]
fn m4_migrate_global_ids_preserves_pin_todos_tombstones_and_rejects_non_gids() {
    let dir = TempDir::new("m4-migrate-gid");
    let db = Db::open(&dir.0).expect("open db");
    let valid_gid = "A1B2C3D4E5F6G7H8I9J0K1L2M3N4O5P7";

    db.remember_conversation(valid_gid, "Hidden GID", "", "unknown");
    db.set_conversation_flags(valid_gid, Some(true), None, None, None);
    db.try_set_conversation_pin(valid_gid, Some("2580"))
        .unwrap();
    let _ = db.insert_local_todo("Hidden GID task", 5_000, valid_gid);

    assert!(db.cache_message(&CacheMessage {
        thread_id: valid_gid,
        direction: "them",
        sender: "Peer",
        text: "To be deleted",
        ts: 4_000,
        msg_id: Some("mg_del"),
        cli_msg_id: Some("cg_del"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert_eq!(
        db.delete_message_exact_in_thread(valid_gid, Some("mg_del"), Some("cg_del")),
        1
    );

    // Numeric target row exists without PIN.
    db.remember_conversation("5551234", "Hidden UID", "", "user");
    // Unvalidated numeric `gid` must be ignored by `migrate_global_ids`.
    db.remember_conversation("9998887", "Unrelated", "", "user");

    db.migrate_global_ids(
        &[
            (valid_gid.into(), "5551234".into(), "Hidden UID".into()),
            ("9998887".into(), "1112223".into(), "Hijack".into()),
        ],
        "9998887",
    );

    // Unvalidated numeric ID was NOT hijacked or turned into cloud.
    let convs = db.conversations();
    let unrelated = convs.iter().find(|c| c.id == "9998887").unwrap();
    assert_eq!(unrelated.conv_type, "user");

    // PIN verifier survived merge onto numeric uid, and hidden local_todo moved to numeric uid (so stays filtered).
    assert!(
        db.verify_conversation_pin_status("5551234")
            .unwrap()
            .is_some()
    );
    assert!(db.list_local_todo_rows().is_empty());
    assert!(
        db.recent_activity_events_with_lang("Me", 20, Lang::En)
            .is_empty()
    );

    // Migrated tombstone blocks resurrection under numeric uid!
    assert!(db.is_message_deleted("5551234", Some("mg_del"), Some("cg_del"), 4_000));
}

#[test]
fn m4_sender_identity_anti_spoofing_and_sync_last_text_guard() {
    let dir = TempDir::new("m4-sender-spoof");
    let db = Db::open(&dir.0).expect("open db");

    // Cache victim's real name under victim_uid.
    db.remember_user("1234567", "Victim Alias");

    // Attacker sets their display name (`sender`) to victim's numeric UID while `sender_uid` is attacker's real UID.
    assert!(db.cache_message(&CacheMessage {
        thread_id: "g_spoof",
        direction: "them",
        sender: "1234567",
        sender_uid: "7654321",
        text: "Spoof attempt @All",
        ts: 1_000,
        msg_id: Some("m_sp_1"),
        msg_type: "webchat",
        ..Default::default()
    }));

    // Attacker's numeric display name must NOT be resolved to Victim Alias in search or unread meta.
    let hits = db
        .search_message_rows(Some("g_spoof"), "Spoof attempt", 10)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_ne!(hits[0].sender, "Victim Alias");

    let names = db.user_names();
    let meta = db.latest_sender_meta_batch(&["g_spoof".to_string()], &names);
    assert_ne!(
        meta.get("g_spoof").map(|m| m.1.as_str()),
        Some("Victim Alias")
    );

    // Unresolved sender IDs and backfill must respect real `sender_uid`, not numeric `sender` display name.
    let unresolved = db.unresolved_sender_ids(Some("g_spoof"), 10);
    assert!(unresolved.contains(&"7654321".to_string()));
    assert!(!unresolved.contains(&"1234567".to_string()));
    assert_eq!(db.backfill_cached_sender_names(), 0);
    assert_eq!(
        db.resolve_sender_names(&[("1234567".into(), "Victim Alias".into())]),
        0
    );

    // Group call badge with numeric `sender` and empty `sender_uid` must NOT promote `sender` into `sender_uid`.
    assert!(db.cache_message(&CacheMessage {
        thread_id: "g_spoof",
        direction: "them",
        sender: "1234567",
        sender_uid: "",
        text: "Group call",
        ts: 2_000,
        msg_id: Some("m_call_badge"),
        msg_type: "chat.recommended",
        ..Default::default()
    }));
    let hist = db.history("g_spoof", None, None, 10).unwrap();
    let badge = hist.iter().find(|r| r.msg_id == "m_call_badge").unwrap();
    assert_eq!(badge.sender_uid, "");

    // Sync partition update must NOT overwrite conversations.last_text with a deleted message's text.
    db.remember_conversation("t_sync_last", "Sync Thread", "", "user");
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_sync_last",
        direction: "them",
        sender: "Peer",
        text: "Visible safe message",
        ts: 1_000,
        msg_id: Some("m_ok"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_sync_last",
        direction: "them",
        sender: "Peer",
        text: "Secret deleted latest",
        ts: 2_000,
        msg_id: Some("m_del_latest"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert_eq!(
        db.delete_message_exact_in_thread("t_sync_last", Some("m_del_latest"), None),
        1
    );
    let conv_upd = SyncConvUpdate {
        conv_type: "user".into(),
        name: "Sync Thread".into(),
        hint_oa: false,
        last_label: "Secret deleted latest".into(),
        last_msg_type: "webchat".into(),
        last_ts: 2_000,
        last_msg_id: "m_del_latest".into(),
        last_cli_msg_id: String::new(),
    };
    let sync_batch = vec![SyncMsgRow {
        direction: "them".into(),
        sender: "Peer".into(),
        text: "Secret deleted latest".into(),
        ts: 2_000,
        msg_id: Some("m_del_latest".into()),
        msg_type: "webchat".into(),
        ..Default::default()
    }];
    db.save_sync_partition_batch("t_sync_last", &sync_batch, Some(&conv_upd));
    let conv = db
        .conversations()
        .into_iter()
        .find(|c| c.id == "t_sync_last")
        .unwrap();
    assert_eq!(conv.last_text, "Visible safe message");
    let _ = HashSet::<String>::new();
}

#[test]
fn purge_trashed_messages_removes_trash_records_tombstones_and_isolates_hidden_threads() {
    let dir = TempDir::new("purge-trash");
    let db = Db::open_for_account(&dir.0, "me_acct").expect("open acct");
    db.remember_conversation("t_pub", "Public Chat", "", "user");
    db.remember_conversation("t_pin", "Locked Chat", "", "user");
    db.try_set_conversation_pin("t_pin", Some("2468"))
        .expect("set pin on locked thread");

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_pub",
        direction: "them",
        sender: "Peer",
        text: "Keep me",
        ts: 1_000,
        msg_id: Some("m_keep"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_pub",
        direction: "them",
        sender: "Peer",
        text: "Trashed msg",
        ts: 2_000,
        msg_id: Some("m_trash"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_pub",
        direction: "them",
        sender: "Peer",
        text: "Hidden msg",
        ts: 2_500,
        msg_id: Some("m_hidden"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_pin",
        direction: "them",
        sender: "Peer",
        text: "Pinned thread trashed",
        ts: 3_000,
        msg_id: Some("m_pin_trash"),
        msg_type: "webchat",
        ..Default::default()
    }));

    assert_eq!(
        db.set_message_trashed("t_pub", "m_trash", "", 2_000, true)
            .expect("trash public"),
        1
    );
    assert_eq!(
        db.set_message_hidden("t_pub", "m_hidden", "", 2_500, true)
            .expect("hide public"),
        1
    );
    assert_eq!(
        db.set_message_trashed("t_pin", "m_pin_trash", "", 3_000, true)
            .expect("trash pin"),
        1
    );

    let purged = db.purge_trashed_messages().expect("purge trashed");
    assert_eq!(
        purged, 1,
        "only non-hidden, non-PIN-locked trashed rows are purged"
    );

    // Visible and individually hidden messages remain intact; trashed public message is gone.
    let pub_hist = db.history("t_pub", None, None, 20).unwrap();
    let pub_ids: Vec<&str> = pub_hist.iter().map(|m| m.msg_id.as_str()).collect();
    assert_eq!(pub_ids, vec!["m_keep", "m_hidden"]);
    assert!(!pub_hist[0].hidden);
    assert!(pub_hist[1].hidden);

    // PIN-locked conversation's trashed message was NOT touched by purge.
    assert_eq!(
        db.set_message_trashed("t_pin", "m_pin_trash", "", 3_000, false)
            .expect("untrash pin message"),
        1
    );

    // Re-caching the purged message via sync must be blocked by its tombstone.
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "t_pub",
        direction: "them",
        sender: "Peer",
        text: "Trashed msg resurrected",
        ts: 2_000,
        msg_id: Some("m_trash"),
        msg_type: "webchat",
        ..Default::default()
    }));

    // Hidden message on public thread is still listed as hidden (not purged).
    let remaining = db.list_hidden_or_trashed_rows(20);
    assert!(remaining.iter().any(|r| r.msg_id == "m_hidden" && r.hidden));
    assert!(!remaining.iter().any(|r| r.msg_id == "m_trash"));
}
