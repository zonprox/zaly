//! Sync batch persistence, group metadata, reactions, and todos tests.

use std::collections::HashSet;

use zalo_domain::i18n::Lang;

use crate::sqlite::testutil::TempDir;
use crate::sqlite::{CacheMessage, ConversationLastUpdate, Db, SyncConvUpdate, SyncMsgRow};

#[test]
fn group_ids_roundtrip_in_settings() {
    let dir = TempDir::new("groupids");
    let db = Db::open(&dir.0).expect("open db");
    assert!(db.group_ids().is_empty());
    let ids = vec!["2000000000000000001".to_string(), "g123".to_string()];
    db.save_group_ids(&ids);
    let got = db.group_ids();
    assert_eq!(got.len(), 2);
    assert!(got.contains("2000000000000000001"));
    assert!(got.contains("g123"));
    db.save_group_ids(&["42".to_string()]);
    assert_eq!(
        db.group_ids().into_iter().collect::<Vec<_>>(),
        vec!["42".to_string()]
    );
}

#[test]
fn merge_group_ids_adds_without_losing_old_registry() {
    let dir = TempDir::new("mergegroupids");
    let db = Db::open(&dir.0).expect("open db");
    db.merge_group_ids(&["2000000000000000001".to_string()]);
    db.merge_group_ids(&["1234567890123456789".to_string()]);
    let got = db.group_ids();
    assert_eq!(got.len(), 2);
    assert!(got.contains("2000000000000000001"));
    assert!(got.contains("1234567890123456789"));
    db.merge_group_ids(&[
        "2000000000000000001".to_string(),
        String::new(),
        "0".to_string(),
    ]);
    assert_eq!(db.group_ids().len(), 2);
    drop(db);
    let db2 = Db::open(&dir.0).expect("reopen db");
    assert_eq!(db2.group_ids().len(), 2);
}

#[test]
fn remember_group_persists_identity_avatar_and_member_count() {
    let dir = TempDir::new("remembergroup");
    let db = Db::open(&dir.0).expect("open db");
    db.remember_group("2000000000000000001", "Dự án Zaly", "https://avt/g.jpg", 5);
    db.remember_group("2000000000000000001", "", "", 0);
    db.remember_group("2000000000000000001", "", "", 8);
    let row = db
        .conversations()
        .into_iter()
        .find(|r| r.id == "2000000000000000001")
        .expect("group row");
    assert_eq!(row.name, "Dự án Zaly");
    assert_eq!(row.avatar, "https://avt/g.jpg");
    assert_eq!(row.member_count, 8);
    assert_eq!(row.conv_type, "group");

    db.remember_conversation("9876543210987654321", "", "", "user");
    db.remember_group("9876543210987654321", "Nhóm mới", "", 3);
    let upgraded = db
        .conversations()
        .into_iter()
        .find(|r| r.id == "9876543210987654321")
        .expect("row");
    assert_eq!(upgraded.conv_type, "group");
    assert_eq!(upgraded.member_count, 3);

    db.remember_group("", "rác", "", 1);
    db.remember_group("0", "rác", "", 1);
    assert!(db.conversations().iter().all(|r| r.name != "rác"));
}

#[test]
fn prune_stale_global_id_groups_cleans_phantom_entries() {
    let dir = TempDir::new("prune-gid-groups");
    let db = Db::open(&dir.0).expect("open db");
    let gid_empty = "PTKF91J5K60LUPR271ILABCDEF123456";
    let gid_with_msg = "VT5FKOEG1MFULKNHH1234567890ABCDE";
    let real_group = "2000000000000000001";
    db.merge_group_ids(&[
        gid_empty.to_string(),
        gid_with_msg.to_string(),
        real_group.to_string(),
    ]);
    db.remember_conversation(gid_empty, "", "", "group");
    db.remember_conversation(gid_with_msg, "", "", "group");
    db.remember_group(real_group, "Nhóm thật", "", 5);
    db.cache_message(&CacheMessage {
        thread_id: gid_with_msg,
        direction: "them",
        sender: "VinaPhone",
        text: "Khuyến mãi",
        ts: 1000,
        msg_id: Some("m1"),
        msg_type: "webchat",
        ..Default::default()
    });

    db.prune_stale_global_id_groups();

    let gids = db.group_ids();
    assert!(gids.contains(real_group));
    assert!(!gids.contains(gid_empty));
    assert!(!gids.contains(gid_with_msg));
    let convs = db.conversations();
    assert!(!convs.iter().any(|c| c.id == gid_empty));
    let kept = convs.iter().find(|c| c.id == gid_with_msg).expect("kept");
    assert_eq!(kept.conv_type, "unknown");
    assert_eq!(
        db.latest_sender_name(gid_with_msg).as_deref(),
        Some("VinaPhone")
    );
}

#[test]
fn conv_msg_status_monotonic_and_hydrates_history_ticks() {
    let dir = TempDir::new("msg-status-wm");
    let db = Db::open(&dir.0).expect("open db");
    for (text, ts, mid, cid) in [
        ("m1", 1000i64, "100", "c1"),
        ("m2", 2000, "200", "c2"),
        ("m3", 3000, "300", "c3"),
    ] {
        db.cache_message(&CacheMessage {
            thread_id: "t1",
            direction: "me",
            text,
            ts,
            msg_id: Some(mid),
            cli_msg_id: Some(cid),
            msg_type: "webchat",
            ..Default::default()
        });
    }

    db.upsert_msg_status("t1", "u1", 150, 250, 5000);
    db.upsert_msg_status("t1", "u1", 50, 100, 6000);
    let rows = db.list_msg_status("t1");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].1, 150);
    assert_eq!(rows[0].2, 250);

    let hist = db.history("t1", None, None, 10).expect("history");
    assert_eq!(hist.len(), 3);
    assert_eq!(hist[0].seen, Some(true));
    assert_eq!(hist[0].delivered, Some(true));
    assert_eq!(hist[1].seen, Some(false));
    assert_eq!(hist[1].delivered, Some(true));
    assert_eq!(hist[2].seen, Some(false));
    assert_eq!(hist[2].delivered, Some(false));
}

#[test]
fn hidden_trashed_messages_and_local_todos_persist_cleanly() {
    let dir = TempDir::new("hidden-trash-todo");
    let db = Db::open(&dir.0).expect("open db");
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "Tin bí mật",
        ts: 1000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "Tin rác",
        ts: 2000,
        msg_id: Some("m2"),
        cli_msg_id: Some("c2"),
        msg_type: "webchat",
        ..Default::default()
    });

    assert_eq!(
        db.set_message_hidden("t1", "m1", "c1", 1000, true).unwrap(),
        1
    );
    assert_eq!(
        db.set_message_trashed("t1", "m2", "c2", 2000, true)
            .unwrap(),
        1
    );

    let hist = db.history("t1", None, None, 10).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].msg_id, "m1");
    assert!(hist[0].hidden);

    let hidden_list = db.list_hidden_or_trashed_rows(20);
    assert_eq!(hidden_list.len(), 2);

    let todo = db.insert_local_todo("Kiểm tra bản build", 0, "t1").unwrap();
    let tid = todo.id.clone();
    assert!(tid.starts_with("local-"));
    assert_eq!(db.list_local_todo_rows().len(), 1);
    db.todo_toggle_local(&tid, true).unwrap();
    assert!(db.list_local_todo_rows()[0].done);
    db.todo_delete_local(&tid).unwrap();
    assert!(db.list_local_todo_rows().is_empty());
}

#[test]
fn recall_messages_by_ids_and_cleanup_recalled_notices() {
    let dir = TempDir::new("recall-undo");
    let db = Db::open(&dir.0).expect("open db");
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "Tin gốc cần thu hồi",
        ts: 1000,
        msg_id: Some("777001"),
        cli_msg_id: Some("c777"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "[Tin nhắn]",
        ts: 2000,
        msg_id: Some("777002"),
        cli_msg_id: Some("c778"),
        msg_type: "chat.undo",
        content: r#"{"content":{"globalMsgId":777001,"cliMsgId":0,"deleteMsg":0}}"#,
        ..Default::default()
    });
    drop(db);
    let db = Db::open(&dir.0).expect("reopen db");
    let hist = db.history("t1", None, None, 10).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].msg_id, "777001");
    assert_eq!(hist[0].msg_type, "chat.undo");
    assert_eq!(hist[0].text, "Tin nhắn đã được thu hồi");

    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        text: "Tin thứ hai",
        ts: 3000,
        msg_id: Some("888001"),
        cli_msg_id: Some("c888"),
        msg_type: "webchat",
        ..Default::default()
    });
    assert_eq!(db.recall_messages_by_ids(&["888001".to_string()]), 1);
    let hist2 = db.history("t1", None, None, 10).unwrap();
    let m2 = hist2.iter().find(|r| r.msg_id == "888001").unwrap();
    assert_eq!(m2.msg_type, "chat.undo");
    assert_eq!(m2.text, "Tin nhắn đã được thu hồi");
}

#[test]
fn recent_activity_events_aggregates_without_deadlock() {
    let dir = TempDir::new("recent-activity");
    let db = Db::open(&dir.0).expect("open db");
    let _ = db.insert_local_todo("Họp sprint chiều nay", 1_765_000_000_000, "g1");
    db.cache_message(&CacheMessage {
        thread_id: "u2",
        direction: "them",
        sender: "An",
        ts: 1_765_000_001_000,
        msg_id: Some("c1"),
        msg_type: "chat.recommended",
        content: r#"{"action":"recommened.calltime","params":"{\"duration\":0,\"callType\":1}"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "Bình",
        text: "Chào @Dô La nhé",
        content: r#"{"mentions":[{"uid":"-1","pos":5,"len":6}]}"#,
        ts: 1_765_000_002_000,
        msg_id: Some("m2"),
        msg_type: "webchat",
        ..Default::default()
    });
    let events = db.recent_activity_events_with_lang("Dô La", 20, Lang::Vi);
    assert!(events.iter().any(|e| e.kind == "reminder"));
    assert!(events.iter().any(|e| e.kind == "call" && e.missed));
    assert!(events.iter().any(|e| e.kind == "activity"));
}

#[test]
fn set_group_avatars_roundtrips_and_caps_at_four() {
    let dir = TempDir::new("group-avatars");
    let db = Db::open(&dir.0).expect("open");
    db.remember_group("g100", "Nhóm A", "", 6);
    db.set_group_avatars(
        "g100",
        &[
            "https://avt/1.jpg".into(),
            "https://avt/default".into(),
            "   ".into(),
            "https://avt/2.jpg".into(),
            "https://avt/1.jpg".into(),
            "https://avt/3.jpg".into(),
            "https://avt/4.jpg".into(),
            "https://avt/5.jpg".into(),
        ],
    );
    db.set_group_avatars("g100", &["https://avt/default".into(), "".into()]);

    let row = db
        .conversations()
        .into_iter()
        .find(|r| r.id == "g100")
        .expect("g100 exists");
    assert_eq!(
        row.member_avatars,
        vec![
            "https://avt/1.jpg",
            "https://avt/2.jpg",
            "https://avt/3.jpg",
            "https://avt/4.jpg",
        ]
    );
}

#[test]
fn prune_empty_synced_conversations_cleans_only_phantom_rows() {
    let dir = TempDir::new("prune-empty-convs");
    {
        let db = Db::open(&dir.0).expect("open");
        db.remember_conversation("phantom_user", "Bạn chưa chat", "", "user");
        db.remember_group("phantom_group", "Nhóm trống", "", 5);
        db.remember_conversation("chatted_preview", "Có preview", "", "user");
        db.update_conversation_last(ConversationLastUpdate {
            id: "chatted_preview",
            conv_type: "user",
            text: "Xin chào",
            msg_type: "webchat",
            ts: 1000,
            msg_id: "m1",
            cli_msg_id: "c1",
        });
        db.remember_conversation("has_msg", "Có tin", "", "user");
        db.cache_message(&CacheMessage {
            thread_id: "has_msg",
            direction: "them",
            sender: "A",
            text: "Hello",
            ts: 2000,
            msg_id: Some("m2"),
            msg_type: "webchat",
            ..Default::default()
        });
        db.remember_conversation("pinned_empty", "Ghim", "", "user");
        db.set_conversation_flags("pinned_empty", None, None, Some(true), None);
        db.remember_conversation("hidden_empty", "Ẩn", "", "user");
        db.set_conversation_flags("hidden_empty", Some(true), None, None, None);
        db.remember_conversation("cloud_empty", "My Documents", "", "cloud");

        let removed = db.prune_empty_synced_conversations();
        assert_eq!(removed, 2);
        let ids: HashSet<String> = db.conversations().into_iter().map(|c| c.id).collect();
        assert!(!ids.contains("phantom_user"));
        assert!(!ids.contains("phantom_group"));
        assert!(ids.contains("chatted_preview"));
        assert!(ids.contains("has_msg"));
        assert!(ids.contains("pinned_empty"));
        assert!(ids.contains("hidden_empty"));
        assert!(ids.contains("cloud_empty"));

        db.remember_conversation("phantom_reopen", "Rỗng reopen", "", "user");
    }
    let db2 = Db::open(&dir.0).expect("reopen");
    let ids2: HashSet<String> = db2.conversations().into_iter().map(|c| c.id).collect();
    assert!(!ids2.contains("phantom_reopen"));
    assert!(ids2.contains("chatted_preview"));
    assert!(ids2.contains("has_msg"));
    assert!(ids2.contains("pinned_empty"));
    assert!(ids2.contains("hidden_empty"));
    assert!(ids2.contains("cloud_empty"));
}

#[test]
fn save_sync_partition_batch_inserts_dedupes_and_updates_conversation_fast() {
    let dir = TempDir::new("sync-batch-fast");
    let db = Db::open(&dir.0).expect("open db");
    let rows: Vec<SyncMsgRow> = (1..=2000)
        .map(|i| SyncMsgRow {
            direction: if i % 2 == 0 {
                "me".into()
            } else {
                "them".into()
            },
            sender: if i % 2 == 0 {
                String::new()
            } else {
                "An".into()
            },
            text: format!("Tin số {i}"),
            ts: 1_700_000_000_000 + i,
            msg_id: Some(format!("mid_{i}")),
            cli_msg_id: Some(format!("cid_{i}")),
            msg_type: "webchat".into(),
            ..Default::default()
        })
        .collect();
    let conv = SyncConvUpdate {
        conv_type: "user".into(),
        name: "An".into(),
        hint_oa: false,
        last_label: "Tin số 2000".into(),
        last_msg_type: "webchat".into(),
        last_ts: 1_700_000_002_000,
        last_msg_id: "mid_2000".into(),
        last_cli_msg_id: "cid_2000".into(),
    };
    let t0 = std::time::Instant::now();
    let n1 = db.save_sync_partition_batch("u_fast", &rows, Some(&conv));
    let elapsed = t0.elapsed();
    assert_eq!(n1, 2000);
    assert!(elapsed < std::time::Duration::from_secs(2));
    let n2 = db.save_sync_partition_batch("u_fast", &rows, Some(&conv));
    assert_eq!(n2, 0);
    let c = db
        .conversations()
        .into_iter()
        .find(|x| x.id == "u_fast")
        .expect("u_fast exists");
    assert_eq!(c.last_text, "Tin số 2000");
    assert_eq!(c.last_ts, 1_700_000_002_000);
}

#[test]
fn unresolved_senders_and_resolve_names_update_group_messages_and_backfill() {
    let dir = TempDir::new("resolve-senders");
    let db = Db::open(&dir.0).expect("open db");
    let gid1 = "26TNDJ1ISF3GGC0TDTE7B45Q9QNNP4O0";
    let gid2 = "2LFA3MOGNDT2K4G29KOID0BUK2EHDLG0";
    db.cache_message(&CacheMessage {
        thread_id: "g_res",
        direction: "them",
        sender: gid1,
        text: "Chào cả nhà",
        ts: 1000,
        msg_id: Some("m1"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "g_res",
        direction: "them",
        sender: gid2,
        text: "Có ai ở sảnh không?",
        ts: 2000,
        msg_id: Some("m2"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "g_res",
        direction: "them",
        sender: "Bạn Quen",
        text: "Có mình",
        ts: 3000,
        msg_id: Some("m3"),
        msg_type: "webchat",
        ..Default::default()
    });

    let unresolved = db.unresolved_sender_ids(Some("g_res"), 50);
    assert_eq!(unresolved.len(), 2);
    assert!(unresolved.contains(&gid1.to_string()));
    assert!(unresolved.contains(&gid2.to_string()));

    let n = db.resolve_sender_names(&[
        (gid1.to_string(), "Thái Trang".to_string()),
        (gid2.to_string(), "Anh Minh B12".to_string()),
    ]);
    assert_eq!(n, 2);
    assert!(db.unresolved_sender_ids(Some("g_res"), 50).is_empty());

    let hist = db.history("g_res", None, None, 10).unwrap();
    let senders: Vec<&str> = hist.iter().map(|v| v.sender.as_str()).collect();
    assert_eq!(senders, vec!["Thái Trang", "Anh Minh B12", "Bạn Quen"]);

    db.cache_message(&CacheMessage {
        thread_id: "g_res",
        direction: "them",
        sender: gid1,
        text: "Tin mới",
        ts: 4000,
        msg_id: Some("m4"),
        msg_type: "webchat",
        ..Default::default()
    });
    assert_eq!(db.backfill_cached_sender_names(), 1);
    let hist2 = db.history("g_res", None, None, 10).unwrap();
    assert_eq!(hist2.last().unwrap().sender, "Thái Trang");
}

#[test]
fn repair_synced_message_labels_fixes_video_doodle_link_and_contact() {
    let dir = TempDir::new("repair-labels");
    let db = Db::open(&dir.0).expect("open db");
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "[Tin nhắn]",
        ts: 1000,
        msg_id: Some("m1"),
        msg_type: "chat.video.msg",
        content: "{}",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "[Tin nhắn]",
        ts: 2000,
        msg_id: Some("m2"),
        msg_type: "chat.doodle",
        content: "{}",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "[Cuộc gọi]",
        ts: 3000,
        msg_id: Some("m3"),
        msg_type: "chat.recommended",
        content: r#"{"action":"recommened.link","href":"https://example.com"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "[Cuộc gọi]",
        ts: 4000,
        msg_id: Some("m4"),
        msg_type: "chat.recommended",
        content: r#"{"action":"recommened.user","params":"123"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "[Cuộc gọi]",
        ts: 5000,
        msg_id: Some("m5"),
        msg_type: "chat.recommended",
        content: r#"{"action":"recommened.misscall"}"#,
        ..Default::default()
    });

    let fixed = db.repair_synced_message_labels();
    assert_eq!(fixed, 4);

    let hist = db.history("t1", None, None, 10).unwrap();
    let texts: Vec<&str> = hist.iter().map(|v| v.text.as_str()).collect();
    assert_eq!(
        texts,
        vec![
            "[Video]",
            "[Hình vẽ]",
            "[Liên kết]",
            "[Danh thiếp]",
            "[Cuộc gọi]"
        ]
    );
}

#[test]
fn conversation_name_and_sync_muted_flags_behave_cleanly() {
    let dir = TempDir::new("conv-name-muted");
    let db = Db::open(&dir.0).expect("open db");

    db.remember_conversation("1000001", "Nguyễn An", "", "user");
    db.remember_conversation("1000002", "1000002", "", "user");
    db.remember_conversation("1000003", "26TNDJ1ISF3GGC0TDTE7B45Q9QNNP4O0", "", "user");
    db.remember_conversation("g_muted", "Nhóm Dev", "", "group");
    db.update_conversation_last(ConversationLastUpdate {
        id: "1000001",
        conv_type: "user",
        text: "hi",
        msg_type: "webchat",
        ts: 1000,
        msg_id: "m1",
        cli_msg_id: "c1",
    });
    db.update_conversation_last(ConversationLastUpdate {
        id: "g_muted",
        conv_type: "group",
        text: "yo",
        msg_type: "webchat",
        ts: 2000,
        msg_id: "m2",
        cli_msg_id: "c2",
    });

    assert_eq!(
        db.conversation_name("1000001").as_deref(),
        Some("Nguyễn An")
    );
    assert_eq!(db.conversation_name("1000002"), None);
    assert_eq!(db.conversation_name("1000003"), None);
    assert_eq!(db.conversation_name("missing"), None);

    db.set_conversation_flags("1000001", None, Some(true), None, None);
    db.sync_muted_flags(&["g_muted".to_string(), "g_unknown".to_string()]);

    let convs = db.conversations();
    assert!(!convs.iter().any(|c| c.id == "g_unknown"));
    assert!(!convs.iter().find(|c| c.id == "1000001").unwrap().muted);
    assert!(convs.iter().find(|c| c.id == "g_muted").unwrap().muted);

    let server_muted = db.server_muted_ids();
    assert!(server_muted.contains("g_muted"));
    assert!(server_muted.contains("g_unknown"));
    assert!(!server_muted.contains("1000001"));
}

#[test]
fn typed_storage_repos_and_localized_activity_events_work() {
    use zalo_domain::i18n::Lang;

    let dir = TempDir::new("typed-repos-i18n");
    let db = Db::open(&dir.0).expect("open db");

    let todo = db
        .insert_local_todo("Review architecture audit", 1_765_000_000_000, "g1")
        .expect("insert todo");
    assert!(todo.id.starts_with("local-"));
    assert_eq!(todo.content, "Review architecture audit");
    assert_eq!(db.list_local_todos().len(), 1);

    db.cache_message(&CacheMessage {
        thread_id: "u2",
        direction: "them",
        sender: "An",
        ts: 1_765_000_001_000,
        msg_id: Some("c1"),
        msg_type: "chat.recommended",
        content: r#"{"action":"recommened.calltime","params":"{\"duration\":0,\"callType\":1}"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "Binh",
        text: "Hello @Alex check @All",
        content: r#"{"mentions":[{"uid":"-1","pos":18,"len":4}]}"#,
        ts: 1_765_000_002_000,
        msg_id: Some("m2"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "Binh",
        text: "Hidden secret item",
        ts: 1_765_000_003_000,
        msg_id: Some("m3"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.set_message_hidden("g1", "m3", "", 1_765_000_003_000, true)
        .unwrap();
    db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "Binh",
        text: "Original before recall",
        ts: 1_765_000_004_000,
        msg_id: Some("m4"),
        msg_type: "webchat",
        ..Default::default()
    });
    assert_eq!(db.recall_messages_by_ids(&["m4".to_string()]), 1);
    db.apply_reaction("m2", "/-heart", "u2", false);

    let hits = db.search_message_hits(Some("g1"), "Alex", 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].msg_id, "m2");

    let react_rows = db
        .filter_message_rows_global("reactions", "me", "Alex", 10)
        .unwrap();
    assert_eq!(react_rows.len(), 1);
    assert_eq!(react_rows[0].msg_id, "m2");

    let hidden_rows = db.list_hidden_or_trashed_rows(10);
    assert_eq!(hidden_rows.len(), 1);
    assert_eq!(hidden_rows[0].msg_id, "m3");

    let (recalled_rows, total_recalled) = db.list_recalled_message_rows_page(None, 10);
    assert_eq!(total_recalled, 1);
    assert_eq!(recalled_rows.len(), 1);
    assert_eq!(recalled_rows[0].msg_id, "m4");

    let vi_events = db.recent_activity_events_with_lang("Alex", 20, Lang::Vi);
    assert!(
        vi_events
            .iter()
            .any(|e| e.kind == "reminder" && e.body == "Nhắc hẹn")
    );
    assert!(
        vi_events
            .iter()
            .any(|e| e.kind == "call" && e.title == "Cuộc gọi video nhỡ")
    );
    assert!(
        vi_events
            .iter()
            .any(|e| e.kind == "activity" && e.title == "Đã nhắc đến bạn")
    );

    let en_events = db.recent_activity_events_with_lang("Alex", 20, Lang::En);
    assert!(
        en_events
            .iter()
            .any(|e| e.kind == "reminder" && e.body == "Reminder")
    );
    assert!(
        en_events
            .iter()
            .any(|e| e.kind == "call" && e.title == "Missed video call")
    );
    assert!(
        en_events
            .iter()
            .any(|e| e.kind == "activity" && e.title == "Mentioned you")
    );
}

#[test]
fn sync_gaps_merges_overlapping_and_adjacent_intervals_within_five_minutes() {
    let dir = TempDir::new("sync-gaps-merge");
    let db = Db::open(&dir.0).expect("open db");
    assert!(db.get_sync_gaps().is_empty());

    // Invalid/zero end bounds are ignored.
    db.record_and_merge_sync_gap(0, 0);
    db.record_and_merge_sync_gap(-100, 0);
    assert!(db.get_sync_gaps().is_empty());

    // Reversed bounds normalize cleanly.
    db.record_and_merge_sync_gap(2_000_000, 1_000_000);
    assert_eq!(db.get_sync_gaps(), vec![(1_000_000, 2_000_000)]);

    // Adjacent within 5 minutes (300_000 ms): 2_000_000 + 300_000 == 2_300_000 -> merges.
    db.record_and_merge_sync_gap(2_300_000, 2_600_000);
    assert_eq!(db.get_sync_gaps(), vec![(1_000_000, 2_600_000)]);

    // Separated by > 5 minutes -> kept distinct.
    db.record_and_merge_sync_gap(3_000_000, 3_500_000);
    assert_eq!(
        db.get_sync_gaps(),
        vec![(1_000_000, 2_600_000), (3_000_000, 3_500_000)]
    );

    // Bridging interval merges all three into one continuous span.
    db.record_and_merge_sync_gap(2_500_000, 2_900_000);
    assert_eq!(db.get_sync_gaps(), vec![(1_000_000, 3_500_000)]);

    db.clear_sync_gaps();
    assert!(db.get_sync_gaps().is_empty());
}

#[test]
fn sync_failed_partitions_crud_retries_and_clearing() {
    let dir = TempDir::new("sync-failed-parts");
    let db = Db::open(&dir.0).expect("open db");
    assert!(db.get_sync_failed_partitions().is_empty());

    db.upsert_sync_failed_partition("  ", 1_000, -1);
    assert!(db.get_sync_failed_partitions().is_empty());

    db.upsert_sync_failed_partition("oneone/u1", 5_000, -17);
    assert_eq!(
        db.get_sync_failed_partitions(),
        vec![("oneone/u1".to_string(), 5_000, -17, 1)]
    );

    // Subsequent failure increments retries, keeps smallest positive from_ts, updates err_code.
    db.upsert_sync_failed_partition("oneone/u1", 3_000, -32);
    db.upsert_sync_failed_partition("oneone/u1", 9_000, -5);
    db.upsert_sync_failed_partition("group/g1", 8_000, 504);

    let rows = db.get_sync_failed_partitions();
    assert_eq!(rows.len(), 2);
    let u1 = rows.iter().find(|r| r.0 == "oneone/u1").unwrap();
    assert_eq!(u1, &("oneone/u1".to_string(), 3_000, -5, 3));
    let g1 = rows.iter().find(|r| r.0 == "group/g1").unwrap();
    assert_eq!(g1, &("group/g1".to_string(), 8_000, 504, 1));

    db.clear_sync_failed_partition("oneone/u1");
    assert_eq!(
        db.get_sync_failed_partitions(),
        vec![("group/g1".to_string(), 8_000, 504, 1)]
    );

    db.clear_all_sync_failed_partitions();
    assert!(db.get_sync_failed_partitions().is_empty());
}

#[test]
fn clear_sync_watermarks_and_wipe_all_clear_gaps_failed_oa_and_blocked() {
    let dir = TempDir::new("wipe-gaps-oa-blocked");
    let db = Db::open(&dir.0).expect("open db");

    db.upsert_sync_watermark("oneone/u1", "u1", 100, 200, true);
    db.record_and_merge_sync_gap(1_000, 2_000);
    db.upsert_sync_failed_partition("group/g1", 1_500, -1);

    db.clear_sync_watermarks();
    assert!(db.get_sync_watermarks().is_empty());
    assert!(db.get_sync_gaps().is_empty());
    assert!(db.get_sync_failed_partitions().is_empty());

    db.record_and_merge_sync_gap(5_000, 6_000);
    db.upsert_sync_failed_partition("group/g2", 5_500, -2);
    db.mark_oa_action_consumed("msg_1:act_hash");
    db.set_blocked_user_flag("10001", true);

    assert!(db.is_oa_action_consumed("msg_1:act_hash"));
    assert!(db.is_oa_action_consumed("oa_consumed:msg_1:act_hash"));
    assert_eq!(db.get_blocked_user_ids(), vec!["10001".to_string()]);

    db.wipe_all().expect("wipe_all");
    assert!(db.get_sync_gaps().is_empty());
    assert!(db.get_sync_failed_partitions().is_empty());
    assert!(!db.is_oa_action_consumed("msg_1:act_hash"));
    assert!(db.get_blocked_user_ids().is_empty());
}

#[test]
fn thread_hidden_muted_flags_reads_flags_safely() {
    let dir = TempDir::new("thread-flags");
    let db = Db::open(&dir.0).expect("open db");

    assert_eq!(db.thread_hidden_muted_flags(""), (false, false));
    assert_eq!(db.thread_hidden_muted_flags("0"), (false, false));
    assert_eq!(db.thread_hidden_muted_flags("missing"), (false, false));

    db.remember_conversation("u_plain", "Plain", "", "user");
    assert_eq!(db.thread_hidden_muted_flags("u_plain"), (false, false));

    db.remember_conversation("u_hid", "Hidden", "", "user");
    db.set_conversation_flags("u_hid", Some(true), Some(false), None, None);
    assert_eq!(db.thread_hidden_muted_flags("u_hid"), (true, false));

    db.remember_conversation("u_mute", "Muted", "", "user");
    db.set_conversation_flags("u_mute", Some(false), Some(true), None, None);
    assert_eq!(db.thread_hidden_muted_flags("u_mute"), (false, true));

    db.set_conversation_flags("u_mute", Some(true), Some(true), None, None);
    assert_eq!(db.thread_hidden_muted_flags("u_mute"), (true, true));
}

#[test]
fn oa_consumed_and_blocked_user_registry_roundtrip() {
    let dir = TempDir::new("oa-blocked-reg");
    let db = Db::open(&dir.0).expect("open db");

    assert!(!db.is_oa_action_consumed(""));
    assert!(!db.is_oa_action_consumed("m99:btn1"));
    db.mark_oa_action_consumed("");
    db.mark_oa_action_consumed("m99:btn1");
    assert!(db.is_oa_action_consumed("m99:btn1"));
    assert!(db.is_oa_action_consumed("oa_consumed:m99:btn1"));

    db.set_blocked_user_flag("", true);
    db.set_blocked_user_flag("0", true);
    db.set_blocked_user_flag("u1", true);
    db.set_blocked_user_flag("u2", true);
    db.set_blocked_user_flag("u1", true);
    assert_eq!(
        db.get_blocked_user_ids(),
        vec!["u2".to_string(), "u1".to_string()]
    );

    db.set_blocked_user_flag("u2", false);
    assert_eq!(db.get_blocked_user_ids(), vec!["u1".to_string()]);

    db.replace_blocked_user_ids(&[
        "u3".to_string(),
        "0".to_string(),
        "u3".to_string(),
        "u4".to_string(),
    ]);
    assert_eq!(
        db.get_blocked_user_ids(),
        vec!["u3".to_string(), "u4".to_string()]
    );
}

#[test]
fn reopening_legacy_db_without_sync_gap_tables_migrates_seamlessly() {
    let dir = TempDir::new("migrate-sync-gaps");
    {
        let db = Db::open(&dir.0).expect("open db");
        let conn = db.lock().expect("lock db");
        conn.execute_batch("DROP TABLE sync_gaps; DROP TABLE sync_failed_partitions;")
            .expect("drop tables to simulate older schema");
    }
    let db2 = Db::open(&dir.0).expect("reopen migrated db");
    db2.record_and_merge_sync_gap(10_000, 20_000);
    db2.upsert_sync_failed_partition("oneone/x", 15_000, 500);
    assert_eq!(db2.get_sync_gaps(), vec![(10_000, 20_000)]);
    assert_eq!(
        db2.get_sync_failed_partitions(),
        vec![("oneone/x".to_string(), 15_000, 500, 1)]
    );
}
