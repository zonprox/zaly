//! High-priority regression invariant tests (sender UID preservation, same-ms album pagination, tombstones, group name guards).

use zalo_domain::model::LocalFileRow;

use crate::sqlite::testutil::TempDir;
use crate::sqlite::{CacheMessage, Db, SyncMsgRow};

#[test]
fn high_05_and_med_04_sender_uid_survives_name_resolution_and_history_keeps_same_ms_album() {
    let dir = TempDir::new("high05-med04-sender-uid-and-album");
    let db = Db::open(&dir.0).expect("open db");
    let gid_alice = "26TNDJ1ISF3GGC0TDTE7B45Q9QNNP4O0";

    assert!(db.cache_message(&CacheMessage {
        thread_id: "g_team",
        direction: "them",
        sender: gid_alice,
        sender_uid: gid_alice,
        text: "Chào nhóm nhé",
        ts: 1_000,
        msg_id: Some("m_alice_1"),
        cli_msg_id: Some("c_alice_1"),
        msg_type: "webchat",
        ..Default::default()
    }));

    assert_eq!(
        db.resolve_sender_names(&[(gid_alice.to_string(), "Alice Nguyễn".to_string())]),
        1
    );
    let h1 = db.history("g_team", None, None, 10).unwrap();
    assert_eq!(h1[0].sender, "Alice Nguyễn");
    assert_eq!(h1[0].sender_uid, gid_alice);

    db.migrate_global_ids(
        &[(
            gid_alice.to_string(),
            "223610310184269999".to_string(),
            "Alice Nguyễn".to_string(),
        )],
        "",
    );
    let h2 = db.history("g_team", None, None, 10).unwrap();
    assert_eq!(h2[0].sender, "Alice Nguyễn");
    assert_eq!(h2[0].sender_uid, "223610310184269999");

    for idx in 1..=4 {
        assert!(db.cache_message(&CacheMessage {
            thread_id: "g_album",
            direction: "them",
            sender: "Alice Nguyễn",
            sender_uid: "223610310184269999",
            text: "[Ảnh]",
            ts: 5_000,
            msg_id: Some(&format!("alb_{idx}")),
            cli_msg_id: Some(&format!("calb_{idx}")),
            msg_type: "chat.photo",
            content: &format!(r#"{{"href":"https://cdn.zalo/alb_{idx}.jpg"}}"#),
        }));
    }
    for (ts, mid) in [
        (2_000i64, "older_1"),
        (6_000, "newer_1"),
        (7_000, "newer_2"),
    ] {
        assert!(db.cache_message(&CacheMessage {
            thread_id: "g_album",
            direction: "me",
            text: mid,
            ts,
            msg_id: Some(mid),
            msg_type: "webchat",
            ..Default::default()
        }));
    }

    let page1 = db.history("g_album", None, None, 4).unwrap();
    assert_eq!(page1.len(), 6);
    let oldest_ts = page1[0].ts;
    assert_eq!(oldest_ts, 5_000);
    let page2 = db.history("g_album", Some(oldest_ts), None, 4).unwrap();
    assert_eq!(page2.len(), 1);
    assert_eq!(page2[0].msg_id, "older_1");
}

#[test]
fn high_08_deleted_tombstones_retain_recent_short_ids_above_2000_and_wipe_all_cleans_everything() {
    let dir = TempDir::new("high08-tombstones-and-wipe");
    {
        let db = Db::open(&dir.0).expect("open db");
        let rows: Vec<SyncMsgRow> = (1..=850i64)
            .map(|i| SyncMsgRow {
                direction: "them".into(),
                sender: "An".into(),
                text: format!("Tin {i}"),
                ts: 1_700_000_000_000 + i * 1000,
                msg_id: Some(format!("m{i}")),
                cli_msg_id: Some(format!("c{i}")),
                msg_type: "webchat".into(),
                ..Default::default()
            })
            .collect();
        assert_eq!(
            db.save_sync_partition_batch("t_very_long_thread_identifier_12345", &rows, None),
            850
        );
        let del_ids: Vec<String> = (1..=850).map(|i| format!("m{i}")).collect();
        assert_eq!(db.delete_messages_by_ids(&del_ids), 850);
        assert!(db.is_message_deleted(
            "t_very_long_thread_identifier_12345",
            Some("m850"),
            None,
            0
        ));
        assert!(db.is_message_deleted(
            "t_very_long_thread_identifier_12345",
            None,
            Some("c850"),
            0
        ));
    }

    let db2 = Db::open(&dir.0).expect("reopen db");
    assert!(db2.is_message_deleted("t_very_long_thread_identifier_12345", Some("m850"), None, 0));
    assert!(db2.is_message_deleted("t_very_long_thread_identifier_12345", None, Some("c850"), 0));

    db2.apply_reaction_ids_action("m_x", "c_x", "act_99", "/-heart", "u1", false);
    db2.upsert_local_file(&LocalFileRow {
        file_key: "fk_1".into(),
        thread_id: "t1".into(),
        msg_id: "m1".into(),
        kind: "image".into(),
        file_name: "a.jpg".into(),
        local_path: "/tmp/nonexistent.jpg".into(),
        size_bytes: 123,
        downloaded_at: 1000,
        last_accessed_at: 1000,
    });
    db2.upsert_msg_status("t1", "u1", 10, 10, 1000);
    db2.upsert_sync_watermark("p1", "t1", 1, 2, true);
    assert!(db2.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        text: "hi",
        ts: 5000,
        msg_id: Some("m_hi"),
        msg_type: "webchat",
        ..Default::default()
    }));
    db2.set_message_hidden("t1", "m_hi", "", 5000, true)
        .unwrap();

    db2.wipe_all().expect("wipe_all");

    assert!(!db2.is_message_deleted("t_very_long_thread_identifier_12345", Some("m850"), None, 0));
    assert!(db2.list_local_files().is_empty());
    assert!(db2.list_msg_status("t1").is_empty());
    assert!(db2.get_sync_watermarks().is_empty());
    let leftover: i64 = db2
        .with_read(|conn| {
            let a: i64 = conn
                .query_row("SELECT COUNT(*) FROM reaction_actions", [], |r| r.get(0))
                .unwrap();
            let b: i64 = conn
                .query_row("SELECT COUNT(*) FROM deleted_tombstones", [], |r| r.get(0))
                .unwrap();
            let c: i64 = conn
                .query_row("SELECT COUNT(*) FROM messages_fts", [], |r| r.get(0))
                .unwrap();
            a + b + c
        })
        .unwrap();
    assert_eq!(leftover, 0);
}

#[test]
fn user_conversation_updates_never_overwrite_group_or_cloud_name() {
    let dir = TempDir::new("guard_group_name");
    let db = Db::open(&dir.0).expect("open");
    db.remember_group(
        "777000111222",
        "Nhóm Cư Dân Phú Đông Premier",
        "https://avt/phudong.jpg",
        52,
    );
    db.remember_conversation("999000111", "Cloud của tôi", "", "cloud");

    db.update_existing_user_conversation("777000111222", "User Lạ", "https://avt/stranger.jpg");
    db.confirm_user_conversation("777000111222", "User Lạ 2", "https://avt/stranger2.jpg");
    db.update_existing_user_conversation("999000111", "Tên Giả", "https://avt/fake.jpg");
    db.confirm_user_conversation("999000111", "Tên Giả 2", "https://avt/fake2.jpg");

    let rows = db.conversations();
    let grp = rows
        .iter()
        .find(|r| r.id == "777000111222")
        .expect("group row");
    assert_eq!(grp.name, "Nhóm Cư Dân Phú Đông Premier");
    assert_eq!(grp.avatar, "https://avt/phudong.jpg");
    assert_eq!(grp.conv_type, "group");

    let cld = rows
        .iter()
        .find(|r| r.id == "999000111")
        .expect("cloud row");
    assert_eq!(cld.name, "Cloud của tôi");
    assert_eq!(cld.conv_type, "cloud");
}

#[test]
fn batch_persist_friend_identities_upgrades_stranger_row_to_cloud_and_sets_send2me_id() {
    let dir = TempDir::new("upgrade_stranger_cloud");
    let db = Db::open(&dir.0).expect("open");
    let cloud_id = "4511173271240897382";
    db.remember_conversation(cloud_id, "Unknown", "", "stranger");

    db.batch_persist_friend_identities(
        Some(cloud_id),
        &[crate::FriendIdentityEntry {
            uid: cloud_id.to_string(),
            name: "Cloud của tôi".to_string(),
            avatar: String::new(),
            mode: crate::FriendConvMode::Cloud,
        }],
    );

    assert_eq!(db.setting("send2me_id").as_deref(), Some(cloud_id));
    let cld = db
        .conversations()
        .into_iter()
        .find(|r| r.id == cloud_id)
        .expect("cloud row");
    assert_eq!(cld.conv_type, "cloud");
    assert_eq!(cld.name, "Cloud của tôi");
}
