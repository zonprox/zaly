//! Milestone M2A storage invariant tests (`deleted_threads`, `thread_drafts`, `saved_albums`,
//! cutoff-scoped thread deletion, error propagation, and single-message trash purge isolation).

use zalo_domain::model::LocalFileRow;
use zalo_domain::ports::storage::ConversationRepository;

use crate::sqlite::Db;
use crate::sqlite::repos::messages::CacheMessage;
use crate::sqlite::testutil::TempDir;

#[test]
fn delete_thread_local_before_preserves_newer_messages_and_records_cutoff() {
    let dir = TempDir::new("m2a-del-before");
    let db = Db::open_for_account(&dir.0, "acct1").expect("open acct");
    db.remember_conversation("oa_1", "Zalo OA", "", "oa");

    assert!(db.cache_message(&CacheMessage {
        thread_id: "oa_1",
        direction: "them",
        sender: "Zalo OA",
        text: "Old promo",
        ts: 1_000,
        msg_id: Some("m_old"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "oa_1",
        direction: "them",
        sender: "Zalo OA",
        text: "Cutoff message",
        ts: 2_000,
        msg_id: Some("m_cut"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "oa_1",
        direction: "them",
        sender: "Zalo OA",
        text: "Arrived during delete",
        ts: 3_000,
        msg_id: Some("m_new"),
        msg_type: "webchat",
        ..Default::default()
    }));

    // Delete everything up to 2_000; message at 3_000 must survive along with the conversation row.
    let repo: &dyn ConversationRepository = &db;
    repo.delete_thread_local_before("oa_1", 2_000)
        .expect("delete before 2000");

    assert_eq!(db.get_deleted_thread_cutoff("oa_1").unwrap(), Some(2_000));
    let hist = db.history("oa_1", None, None, 20).expect("history");
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].msg_id, "m_new");

    let conv = db
        .conversations()
        .into_iter()
        .find(|c| c.id == "oa_1")
        .expect("conversation row kept for newer message");
    assert_eq!(conv.last_ts, 3_000);
    assert_eq!(conv.last_text, "Arrived during delete");

    // When no newer message exists, conversation row is removed and cutoff advances monotonically.
    repo.delete_thread_local_before("oa_1", 3_500)
        .expect("delete before 3500");
    assert_eq!(db.get_deleted_thread_cutoff("oa_1").unwrap(), Some(3_500));
    assert!(db.history("oa_1", None, None, 20).unwrap().is_empty());
    assert!(!db.conversations().iter().any(|c| c.id == "oa_1"));
}

#[test]
fn delete_thread_local_before_propagates_sqlite_errors() {
    let dir = TempDir::new("m2a-del-err");
    let db = Db::open(&dir.0).expect("open db");
    db.remember_conversation("t_err", "Err Thread", "", "user");
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t_err",
        direction: "them",
        sender: "Peer",
        text: "Hello",
        ts: 1_000,
        msg_id: Some("m1"),
        msg_type: "webchat",
        ..Default::default()
    }));

    // Install a failing BEFORE DELETE trigger on conversations to simulate a SQLite error.
    {
        let conn = db.lock().unwrap();
        conn.execute_batch(
            "CREATE TRIGGER abort_conv_del BEFORE DELETE ON conversations
             BEGIN
                 SELECT RAISE(ABORT, 'simulated sqlite failure');
             END;",
        )
        .unwrap();
    }

    let err = db
        .delete_thread_local_before("t_err", 2_000)
        .expect_err("must propagate SQLite error instead of swallowing");
    assert!(
        err.to_string().contains("simulated sqlite failure"),
        "unexpected error: {err}"
    );
    // Transaction rolled back cleanly: message and conversation remain intact.
    assert_eq!(db.history("t_err", None, None, 10).unwrap().len(), 1);
    assert!(db.get_deleted_thread_cutoff("t_err").unwrap().is_none());
}

#[test]
fn thread_drafts_and_saved_albums_roundtrip_and_wipe_cleanly() {
    let dir = TempDir::new("m2a-drafts-albums");
    let db = Db::open(&dir.0).expect("open db");

    assert!(db.get_thread_draft("t1").unwrap().is_none());
    db.upsert_thread_draft(
        "t1",
        "Draft message",
        r#"{"bold":true}"#,
        r#"{"msg_id":"q1"}"#,
        12_345,
    )
    .expect("upsert draft");
    let draft = db.get_thread_draft("t1").unwrap().expect("saved draft");
    assert_eq!(draft.draft_text, "Draft message");
    assert_eq!(draft.fmt_json, r#"{"bold":true}"#);
    assert_eq!(draft.quote_json, r#"{"msg_id":"q1"}"#);
    assert_eq!(draft.updated_at, 12_345);

    db.delete_thread_draft("t1").expect("delete draft");
    assert!(db.get_thread_draft("t1").unwrap().is_none());

    assert!(db.get_saved_album("alb_1").unwrap().is_none());
    db.upsert_saved_album("alb_1", "/tmp/Downloads/Album1", 99_000)
        .expect("upsert album");
    let alb = db.get_saved_album("alb_1").unwrap().expect("saved album");
    assert_eq!(alb.saved_dir, "/tmp/Downloads/Album1");
    assert_eq!(alb.saved_at, 99_000);
    assert_eq!(db.list_saved_albums().unwrap().len(), 1);

    db.upsert_thread_draft("t2", "Keep until wipe", "{}", "{}", 100)
        .unwrap();
    db.upsert_deleted_thread("oa_del", 5_000).unwrap();
    db.wipe_all().expect("wipe_all");

    assert!(db.get_thread_draft("t2").unwrap().is_none());
    assert!(db.list_saved_albums().unwrap().is_empty());
    assert!(db.deleted_thread_cutoffs().unwrap().is_empty());
}

#[test]
fn files_repo_propagates_delete_and_commit_errors() {
    let dir = TempDir::new("m2a-files-err");
    let db = Db::open(&dir.0).expect("open db");
    let sample = dir.0.join("a.bin");
    std::fs::write(&sample, b"abc").unwrap();
    db.upsert_local_file(&LocalFileRow {
        file_key: "fk_1".into(),
        thread_id: "t_f".into(),
        msg_id: "m1".into(),
        kind: "file".into(),
        file_name: "a.bin".into(),
        local_path: sample.to_string_lossy().into_owned(),
        size_bytes: 3,
        downloaded_at: 100,
        last_accessed_at: 100,
    });

    {
        let conn = db.lock().unwrap();
        conn.execute_batch(
            "CREATE TRIGGER abort_lf_del BEFORE DELETE ON local_files
             BEGIN
                 SELECT RAISE(ABORT, 'local_files delete denied');
             END;",
        )
        .unwrap();
    }

    let err = db
        .try_delete_local_files_for_threads(&["t_f".into()], None, None)
        .expect_err("must propagate DELETE error from local_files");
    assert!(err.to_string().contains("local_files delete denied"));
    assert!(db.lookup_local_file("fk_1").is_some());
}

#[test]
fn purge_single_trashed_message_isolates_hidden_and_pin_locked_threads() {
    let dir = TempDir::new("m2a-single-purge");
    let db = Db::open_for_account(&dir.0, "acct1").expect("open db");

    db.remember_conversation("t_pub", "Public", "", "user");
    db.remember_conversation("t_hid", "Hidden", "", "user");
    db.set_conversation_flags("t_hid", Some(true), None, None, None);
    db.remember_conversation("t_pin", "Locked", "", "user");
    db.try_set_conversation_pin("t_pin", Some("1357"))
        .expect("set pin");

    for (tid, mid, txt, ts) in [
        ("t_pub", "m_pub_1", "Trash one", 1_000),
        ("t_pub", "m_pub_2", "Trash two", 2_000),
        ("t_hid", "m_hid_1", "Hidden trash", 3_000),
        ("t_pin", "m_pin_1", "Pinned trash", 4_000),
    ] {
        assert!(db.cache_message(&CacheMessage {
            thread_id: tid,
            direction: "them",
            sender: "Peer",
            text: txt,
            ts,
            msg_id: Some(mid),
            msg_type: "webchat",
            ..Default::default()
        }));
        assert_eq!(db.set_message_trashed(tid, mid, "", ts, true).unwrap(), 1);
    }

    // Refuse hidden conversation.
    let hid_err = db
        .purge_single_trashed_message("t_hid", "m_hid_1", "")
        .expect_err("must refuse hidden thread");
    assert!(hid_err.contains("hidden or PIN-locked"));

    // Refuse PIN-locked conversation.
    let pin_err = db
        .purge_single_trashed_message("t_pin", "m_pin_1", "")
        .expect_err("must refuse PIN-locked thread");
    assert!(pin_err.contains("hidden or PIN-locked"));

    // Purge only m_pub_1 on public thread; m_pub_2 remains trashed.
    assert!(
        db.purge_single_trashed_message("t_pub", "m_pub_1", "")
            .expect("purge single")
    );
    assert!(
        !db.purge_single_trashed_message("t_pub", "m_pub_1", "")
            .expect("second purge returns false")
    );

    // Resurrection of m_pub_1 is blocked by tombstone.
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "t_pub",
        direction: "them",
        sender: "Peer",
        text: "Resurrected",
        ts: 1_000,
        msg_id: Some("m_pub_1"),
        msg_type: "webchat",
        ..Default::default()
    }));

    // m_pub_2 is still in trash.
    let trashed = db.list_hidden_or_trashed_rows(20);
    assert!(trashed.iter().any(|r| r.msg_id == "m_pub_2" && r.trashed));
    assert!(!trashed.iter().any(|r| r.msg_id == "m_pub_1"));
}

#[test]
fn pre_m2a_legacy_v1_0_0_db_migrates_cleanly_and_preserves_rows() {
    let dir = TempDir::new("m2a-legacy-migration");
    let db_path = dir.0.join("zaly.db");
    let sample_file = dir.0.join("doc.pdf");
    std::fs::write(&sample_file, b"%PDF-1.4 sample").unwrap();
    let sample_file_str = sample_file.to_string_lossy().replace('\'', "''");

    {
        let raw = rusqlite::Connection::open(&db_path).expect("open raw sqlite");
        raw.execute_batch(&format!(
            "CREATE TABLE messages (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 thread_id TEXT NOT NULL,
                 direction TEXT NOT NULL,
                 sender TEXT,
                 text TEXT NOT NULL,
                 ts INTEGER NOT NULL,
                 msg_id TEXT,
                 cli_msg_id TEXT,
                 msg_type TEXT
             );
             CREATE TABLE conversations (
                 id TEXT PRIMARY KEY,
                 name TEXT NOT NULL DEFAULT '',
                 avatar TEXT NOT NULL DEFAULT '',
                 conv_type TEXT NOT NULL DEFAULT 'unknown',
                 hidden INTEGER NOT NULL DEFAULT 0,
                 muted INTEGER NOT NULL DEFAULT 0,
                 pinned INTEGER NOT NULL DEFAULT 0,
                 unread INTEGER NOT NULL DEFAULT 0,
                 last_ts INTEGER NOT NULL DEFAULT 0,
                 last_msg_id TEXT NOT NULL DEFAULT '',
                 last_cli_msg_id TEXT NOT NULL DEFAULT '',
                 last_text TEXT NOT NULL DEFAULT '',
                 last_msg_type TEXT NOT NULL DEFAULT '',
                 updated_at INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE reaction_actions (
                 action_id TEXT PRIMARY KEY,
                 msg_id TEXT NOT NULL DEFAULT '',
                 cli_msg_id TEXT NOT NULL DEFAULT '',
                 icon TEXT NOT NULL DEFAULT '',
                 uid TEXT NOT NULL DEFAULT '',
                 removed INTEGER NOT NULL DEFAULT 0,
                 ts INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE deleted_tombstones (
                 tomb_key TEXT PRIMARY KEY,
                 deleted_at INTEGER NOT NULL
             );
             CREATE TABLE local_files (
                 file_key TEXT PRIMARY KEY,
                 thread_id TEXT NOT NULL DEFAULT '',
                 msg_id TEXT NOT NULL DEFAULT '',
                 kind TEXT NOT NULL DEFAULT 'file',
                 file_name TEXT NOT NULL DEFAULT '',
                 local_path TEXT NOT NULL DEFAULT '',
                 size_bytes INTEGER NOT NULL DEFAULT 0,
                 downloaded_at INTEGER NOT NULL DEFAULT 0,
                 last_accessed_at INTEGER NOT NULL DEFAULT 0
             );

             INSERT INTO conversations (id, name, conv_type, last_ts, last_msg_id, last_text, last_msg_type, updated_at)
             VALUES ('oa_legacy', 'Legacy OA', 'oa', 3000, 'm_new', 'Newer legacy msg', 'webchat', 3000),
                    ('t_keep', 'Legacy Friend', 'user', 2000, 'm_keep', 'Keep me', 'webchat', 2000);

             INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, cli_msg_id, msg_type)
             VALUES ('oa_legacy', 'them', 'Legacy OA', 'Old legacy msg', 1000, 'm_old', 'c_old', 'webchat'),
                    ('oa_legacy', 'them', 'Legacy OA', 'Newer legacy msg', 3000, 'm_new', 'c_new', 'webchat'),
                    ('t_keep', 'me', 'Me', 'Keep me', 2000, 'm_keep', 'c_keep', 'webchat');

             INSERT INTO reaction_actions (action_id, msg_id, cli_msg_id, icon, uid, removed, ts)
             VALUES ('act_legacy_1', 'm_keep', 'c_keep', '/-heart', 'u1', 0, 2001);

             INSERT INTO deleted_tombstones (tomb_key, deleted_at)
             VALUES ('m_deleted_legacy', 1500);

             INSERT INTO local_files (file_key, thread_id, msg_id, kind, file_name, local_path, size_bytes, downloaded_at, last_accessed_at)
             VALUES ('fk_legacy', 't_keep', 'm_keep', 'file', 'doc.pdf', '{sample_file_str}', 15, 2000, 2000);",
        ))
        .expect("seed legacy v1.0.0 schema");
    }

    let db = Db::open(&dir.0).expect("open migrated db via Db::open");

    // Existing rows must remain intact after migration.
    let oa_hist = db
        .history("oa_legacy", None, None, 20)
        .expect("oa_legacy history");
    assert_eq!(oa_hist.len(), 2);
    assert_eq!(oa_hist[0].msg_id, "m_old");
    assert_eq!(oa_hist[1].msg_id, "m_new");

    let keep_hist = db
        .history("t_keep", None, None, 20)
        .expect("t_keep history");
    assert_eq!(keep_hist.len(), 1);
    assert_eq!(keep_hist[0].msg_id, "m_keep");

    let convs = db.conversations();
    assert!(convs.iter().any(|c| c.id == "oa_legacy"));
    assert!(convs.iter().any(|c| c.id == "t_keep"));
    assert!(db.is_message_deleted("oa_legacy", Some("m_deleted_legacy"), None, 0));
    assert!(db.lookup_local_file("fk_legacy").is_some());
    let ra_count: i64 = db
        .with_read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM reaction_actions WHERE action_id = 'act_legacy_1'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0)
        })
        .unwrap();
    assert_eq!(ra_count, 1);

    // M2A tables and migrated columns (`deleted_threads`, `thread_drafts`, `saved_albums`, `replied`, `pinned_recall`) work immediately.
    let repo: &dyn ConversationRepository = &db;
    repo.delete_thread_local_before("oa_legacy", 2_000)
        .expect("delete_thread_local_before on migrated DB");
    assert_eq!(
        db.get_deleted_thread_cutoff("oa_legacy").unwrap(),
        Some(2_000)
    );
    let oa_after = db.history("oa_legacy", None, None, 20).unwrap();
    assert_eq!(oa_after.len(), 1);
    assert_eq!(oa_after[0].msg_id, "m_new");

    db.upsert_thread_draft("t_keep", "Migrated draft", "{}", "{}", 5_000)
        .expect("upsert_thread_draft on migrated DB");
    let draft = db
        .get_thread_draft("t_keep")
        .unwrap()
        .expect("migrated draft readable");
    assert_eq!(draft.draft_text, "Migrated draft");

    db.upsert_saved_album("alb_legacy", "/tmp/Albums/Migrated", 6_000)
        .expect("upsert_saved_album on migrated DB");
    let album = db
        .get_saved_album("alb_legacy")
        .unwrap()
        .expect("migrated album readable");
    assert_eq!(album.saved_dir, "/tmp/Albums/Migrated");

    db.mark_stranger_replied("t_keep")
        .expect("replied column works after migration");
    assert!(db.replied_thread_ids().contains("t_keep"));
    db.mark_local_file_pinned("fk_legacy");
    let pinned: i64 = db
        .with_read(|conn| {
            conn.query_row(
                "SELECT pinned_recall FROM local_files WHERE file_key = 'fk_legacy'",
                [],
                |r| r.get(0),
            )
            .unwrap_or(0)
        })
        .unwrap();
    assert_eq!(pinned, 1);
}
