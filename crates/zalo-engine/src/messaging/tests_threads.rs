//! Migrated thread merging, unread resolution, hidden-preview masking, and PIN tests (`zalo-app/src/chat.rs`).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use md5::Digest as _;
use serde_json::{Value, json};
use zalo_domain::model::conversation::ConversationRow;
use zalo_storage::vault::encode_hex;
use zalo_storage::{CacheMessage, ConversationLastUpdate, Db};

use super::moderation::{set_thread_pin, verify_thread_pin};
use super::threads_enrich::{missing_group_name_ids, parse_muted_ids};
use super::threads_merge::{MergeSourcesInput, is_group_thread, merge_thread_sources};
use crate::context::EngineContext;

fn temp_db(tag: &str) -> (Db, PathBuf) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("zaly-merge-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(&dir).expect("open db");
    (db, dir)
}

fn reg_row(id: &str, name: &str, conv_type: &str) -> ConversationRow {
    ConversationRow {
        id: id.to_string(),
        name: name.to_string(),
        conv_type: conv_type.to_string(),
        ..Default::default()
    }
}

#[test]
fn merge_applies_persisted_group_identity_member_and_avatar() {
    let (db, dir) = temp_db("group-identity");
    db.remember_group(
        "2000000000000000001",
        "Project Zaly",
        "https://avt/z.png",
        7,
    );
    db.update_conversation_last(ConversationLastUpdate {
        id: "2000000000000000001",
        conv_type: "group",
        text: "meeting at 9am",
        msg_type: "webchat",
        ts: 12_000,
        msg_id: "m1",
        cli_msg_id: "c1",
    });
    let registry = db.conversations();
    let mut out: Vec<Value> = Vec::new();
    let group_ids = db.group_ids();
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &registry,
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &group_ids,
    });
    let t = out
        .iter()
        .find(|t| t["id"] == "2000000000000000001")
        .expect("group must appear in threads");
    assert_eq!(t["group"], true);
    assert_eq!(t["name"], "Project Zaly");
    assert_eq!(t["avatar"], "https://avt/z.png");
    assert_eq!(t["member"], 7);
    assert_eq!(t["last"], "meeting at 9am");
    assert!(!missing_group_name_ids(&out).contains(&"2000000000000000001".to_string()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_materializes_local_only_synced_threads() {
    let (db, dir) = temp_db("local-only");
    let mut r = reg_row("1100000123", "Stranger", "user");
    r.last_text = "Hello there".into();
    r.last_ts = 9_000;
    let registry = vec![r];
    let mut out = vec![json!({"id": "u1", "name": "An", "last": "", "avatar": ""})];
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &registry,
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    assert_eq!(out.len(), 2);
    let t = out
        .iter()
        .find(|t| t["id"] == "1100000123")
        .expect("synced thread");
    assert_eq!(t["name"], "Stranger");
    assert_eq!(t["last"], "Hello there");
    assert_eq!(t["lastTs"], 9_000);
    assert_eq!(t["derived"], true);
    assert_eq!(t["hidden"], false);
    assert_eq!(out[0]["hidden"], false);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_keeps_hidden_conversations_and_overlays_flags() {
    let (db, dir) = temp_db("hidden");
    let mut hidden_row = reg_row("u9", "Hidden Friend", "user");
    hidden_row.hidden = true;
    hidden_row.muted = true;
    let mut oa_row = reg_row("u1", "An", "oa");
    oa_row.last_text = "Registry message".into();
    oa_row.last_ts = 800;
    let registry = vec![oa_row, hidden_row];

    db.remember_conversation("u1", "An", "", "oa");
    db.update_conversation_last(ConversationLastUpdate {
        id: "u1",
        conv_type: "oa",
        text: "Registry message",
        msg_type: "webchat",
        ts: 800,
        msg_id: "m1",
        cli_msg_id: "",
    });
    db.remember_conversation("u9", "Hidden Friend", "", "user");
    db.set_conversation_flags("u9", Some(true), Some(true), None, None);
    let loaded = db.conversations();
    assert_eq!(loaded.len(), 2);

    let mut out = vec![
        json!({"id": "u1", "name": "An", "last": "", "avatar": "", "oa": false}),
        json!({"id": "uX", "name": "Unrelated", "last": "", "avatar": ""}),
    ];
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &registry,
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    let u1 = out.iter().find(|t| t["id"] == "u1").expect("u1");
    assert_eq!(u1["oa"], true);
    assert_eq!(u1["last"], "Registry message");
    assert_eq!(u1["lastTs"], 800);
    assert_eq!(u1["hidden"], false);

    let u9 = out.iter().find(|t| t["id"] == "u9").expect("hidden thread");
    assert_eq!(u9["hidden"], true);
    assert_eq!(u9["muted"], true);
    assert_eq!(u9["name"], "Hidden Friend");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_dedupes_and_fills_names_for_fallback_ids() {
    let (db, dir) = temp_db("dedupe");
    let mut out = vec![json!({"id": "u2", "name": "u2", "last": "", "avatar": ""})];
    let registry = vec![reg_row("u2", "Binh", "user")];
    let mut last = HashMap::new();
    last.insert("u2".to_string(), ("hello".to_string(), 500i64, 0i64));
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &last,
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &registry,
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["name"], "Binh");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_numeric_group_ids_stay_groups_and_named() {
    let (db, dir) = temp_db("group");
    let gid = "2000000000000000001";
    assert!(!is_group_thread(gid));
    let mut group_ids = HashSet::new();
    group_ids.insert(gid.to_string());
    let mut r = reg_row(gid, "", "group");
    r.last_text = "Group msg".into();
    r.last_ts = 1_200;
    let mut names = HashMap::new();
    names.insert(gid.to_string(), "Dev Group".to_string());
    let mut out: Vec<Value> = Vec::new();
    let mut last = HashMap::new();
    last.insert(gid.to_string(), ("Group msg".to_string(), 1_200i64, 2i64));
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &last,
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &[r],
        db: &db,
        me_uid: "me1",
        names: &names,
        group_ids: &group_ids,
    });
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["id"], gid);
    assert_eq!(out[0]["group"], true);
    assert_eq!(out[0]["name"], "Dev Group");
    assert_eq!(out[0]["last"], "Group msg");
    assert_eq!(out[0]["unread"], 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_does_not_double_count_server_hint_and_registry() {
    let (db, dir) = temp_db("dup-unread");
    let mut r = reg_row("u1", "An", "user");
    r.unread = 5;
    r.last_ts = 2_000;
    let mut out: Vec<Value> = Vec::new();
    let mut last = HashMap::new();
    last.insert("u1".to_string(), ("hi".to_string(), 2_000i64, 2i64));
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &last,
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &[r],
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["unread"], 5);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_watermark_clears_stale_unread() {
    let (db, dir) = temp_db("stale");
    let mut r = reg_row("u2", "Binh", "user");
    r.unread = 7;
    r.last_ts = 9_000;
    r.last_msg_id = "9000".into();
    db.cache_message(&CacheMessage {
        thread_id: "u2",
        direction: "them",
        sender: "Binh",
        sender_uid: "",
        text: "last msg",
        ts: 9_000,
        msg_id: Some("9000"),
        cli_msg_id: None,
        msg_type: "webchat",
        content: "",
    });
    db.update_conversation_last(ConversationLastUpdate {
        id: "u2",
        conv_type: "user",
        text: "last msg",
        msg_type: "webchat",
        ts: 9_000,
        msg_id: "9000",
        cli_msg_id: "",
    });
    let mut out: Vec<Value> = Vec::new();
    let mut watermarks = HashMap::new();
    watermarks.insert("u2".to_string(), "9000".to_string());
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &watermarks,
        registry: &[r],
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    assert_eq!(out[0]["unread"], 0);
    let row = db
        .conversations()
        .into_iter()
        .find(|x| x.id == "u2")
        .expect("registry");
    assert_eq!(row.unread, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_watermark_counts_unread_from_cache() {
    let (db, dir) = temp_db("watermark-count");
    for (ts, id, text) in [
        (1_000, "1000", "msg 1"),
        (2_000, "2000", "msg 2"),
        (3_000, "3000", "watermark"),
        (4_000, "4000", "new 1"),
        (5_000, "5000", "new 2"),
    ] {
        db.cache_message(&CacheMessage {
            thread_id: "u3",
            direction: "them",
            sender: "Cuong",
            sender_uid: "",
            text,
            ts,
            msg_id: Some(id),
            cli_msg_id: None,
            msg_type: "webchat",
            content: "",
        });
    }
    let del = r#"[{"globalDelMsgId":"5000","clientDelMsgId":0}]"#;
    db.cache_message(&CacheMessage {
        thread_id: "u3",
        direction: "them",
        sender: "Cuong",
        sender_uid: "",
        text: "[Tin nhắn]",
        ts: 6_000,
        msg_id: Some("6000"),
        cli_msg_id: None,
        msg_type: "chat.delete",
        content: del,
    });
    db.update_conversation_last(ConversationLastUpdate {
        id: "u3",
        conv_type: "user",
        text: "",
        msg_type: "",
        ts: 6_000,
        msg_id: "6000",
        cli_msg_id: "",
    });
    let r = reg_row("u3", "Cuong", "user");
    let mut out: Vec<Value> = Vec::new();
    let mut watermarks = HashMap::new();
    watermarks.insert("u3".to_string(), "3000".to_string());
    let mut unread_set = HashSet::new();
    unread_set.insert("u3".to_string());
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &unread_set,
        watermarks: &watermarks,
        registry: &[r],
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    assert_eq!(out[0]["unread"], 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_hidden_thread_stays_hidden_even_with_unread() {
    let (db, dir) = temp_db("hidden-unread");
    let mut hidden_row = reg_row("u7", "Hidden Friend", "user");
    hidden_row.hidden = true;
    hidden_row.unread = 3;
    hidden_row.last_ts = 5_000;
    let registry = vec![hidden_row];
    db.remember_conversation("u7", "Hidden Friend", "", "user");
    db.set_conversation_flags("u7", Some(true), None, None, Some(3));
    let mut out = vec![json!({"id": "u7", "name": "u7", "last": "", "avatar": ""})];
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &registry,
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    let t = out.iter().find(|t| t["id"] == "u7").expect("hidden thread");
    assert_eq!(t["hidden"], true);
    assert_eq!(t["unread"], 3);
    assert!(!t["muted"].as_bool().unwrap_or(false));
    assert_eq!(t["name"], "Hidden Friend");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_local_read_state_wins_over_stale_server_hint() {
    let (db, dir) = temp_db("local-read");
    let mut r = reg_row("u4", "Dung", "user");
    r.last_ts = 4_000;
    r.last_msg_id = "4000".into();
    r.last_seen_ts = 4_000;
    db.remember_conversation("u4", "Dung", "", "user");
    db.mark_thread_read("u4");
    let mut out: Vec<Value> = Vec::new();
    let mut last = HashMap::new();
    last.insert("u4".to_string(), ("hello".to_string(), 4_000i64, 1i64));
    let mut unread_set = HashSet::new();
    unread_set.insert("u4".to_string());
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &last,
        unread: &unread_set,
        watermarks: &HashMap::new(),
        registry: &[r],
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    assert_eq!(out[0]["unread"], 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_preview_excludes_chat_delete_rows() {
    let (db, dir) = temp_db("preview");
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u8",
        direction: "them",
        sender: "A",
        sender_uid: "",
        text: "visible msg",
        ts: 1_000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        content: "",
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u8",
        direction: "them",
        sender: "A",
        sender_uid: "",
        text: "deleted msg",
        ts: 1_500,
        msg_id: Some("m2"),
        cli_msg_id: Some("c2"),
        msg_type: "webchat",
        content: "",
    }));
    let del_content = r#"[{"globalDelMsgId":"m2","clientDelMsgId":0}]"#;
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u8",
        direction: "them",
        sender: "A",
        sender_uid: "",
        text: "[Tin nhắn]",
        ts: 3_000,
        msg_id: Some("m3"),
        cli_msg_id: Some("c3"),
        msg_type: "chat.delete",
        content: del_content,
    }));
    let r = reg_row("u8", "Friend Eight", "user");
    let mut out: Vec<Value> = Vec::new();
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &[r],
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    let t = out.iter().find(|t| t["id"] == "u8").expect("u8");
    assert_eq!(t["last"], "visible msg");
    assert_ne!(t["last"], "[Tin nhắn]");
    assert_eq!(t["lastTs"], 1_000);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cloud_thread_named_from_registry_type() {
    let (db, dir) = temp_db("cloud");
    let mut r = reg_row("me1", "", "cloud");
    r.last_text = "notes".into();
    r.last_ts = 700;
    let mut out: Vec<Value> = Vec::new();
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &[r],
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["name"], "Cloud của tôi");
    assert_eq!(out[0]["cloud"], true);
    assert_eq!(out[0]["last"], "notes");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn parse_muted_ids_handles_chat_and_group_entries_and_expiry() {
    let now = 1_700_000_000i64;
    let payload = json!({
        "data": {
            "chatEntries": [
                {"id": "u1001", "duration": -1, "startTime": 1_699_000_000},
                {"uid": "1002", "duration": 3600, "startTime": 1_699_998_000},
                {"id": "1003", "duration": 600, "startTime": 1_699_990_000},
                {"id": "1004", "duration": 0}
            ],
            "groupChatEntries": [
                {"id": "g2001", "duration": -1},
                {"grid": "2002", "endTime": 1_700_005_000_000i64},
                {"grid": "2003", "endTime": 1_699_000_000},
                {"id": "group/2004", "duration": -1}
            ]
        }
    });
    let ids = parse_muted_ids(&payload, now);
    assert_eq!(ids, vec!["1001", "1002", "1004", "2001", "2002", "2004"]);

    let unwrapped = payload.get("data").unwrap();
    assert_eq!(parse_muted_ids(unwrapped, now), ids);
}

#[test]
fn verify_thread_pin_is_fail_closed_and_upgrades_legacy_md5_when_owned() {
    let dir = std::env::temp_dir().join(format!("zalo-engine-pin-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = EngineContext::new_headless(dir.clone()).expect("EngineContext::new_headless");
    ctx.db
        .switch_account_with_master_key(&dir, "1000777", &[0x42u8; 32])
        .expect("switch_account");

    assert!(!verify_thread_pin(&ctx, "", "1234"));
    assert!(!verify_thread_pin(&ctx, "t_nopin", "1234"));
    assert!(!verify_thread_pin(&ctx, "t_nopin", "123"));
    assert!(!verify_thread_pin(&ctx, "t_nopin", "12a4"));

    set_thread_pin(&ctx, "t_secret", Some("2468")).expect("set_thread_pin");
    let (_, stored_hash) = ctx.db.conversation_pin("t_secret").expect("stored pin");
    assert!(
        stored_hash.starts_with("$argon2id$v=19$"),
        "PIN must be hashed with PHC Argon2id: {stored_hash}"
    );
    assert!(!verify_thread_pin(&ctx, "t_secret", "0000"));
    assert!(!verify_thread_pin(&ctx, "t_secret", " 2468 "));
    assert!(verify_thread_pin(&ctx, "t_secret", "2468"));

    let legacy_salt = "deadbeef";
    let legacy_md5 = encode_hex(&md5::Md5::digest(format!("{legacy_salt}9876").as_bytes()));
    ctx.db
        .set_legacy_md5_pin("t_legacy", legacy_salt, &legacy_md5);
    assert!(!verify_thread_pin(&ctx, "t_legacy", "1111"));
    assert!(!verify_thread_pin(&ctx, "t_legacy", "9876"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn merge_thread_sources_never_surfaces_hidden_message_preview() {
    let (db, dir) = temp_db("hidden-preview");
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u_hid",
        direction: "them",
        sender: "An",
        sender_uid: "",
        text: "Visible valid message",
        ts: 1_000,
        msg_id: Some("m_vis"),
        cli_msg_id: Some("c_vis"),
        msg_type: "webchat",
        content: "",
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u_hid",
        direction: "them",
        sender: "An",
        sender_uid: "",
        text: "Top secret bank password",
        ts: 2_000,
        msg_id: Some("m_hid"),
        cli_msg_id: Some("c_hid"),
        msg_type: "webchat",
        content: "",
    }));
    db.update_conversation_last(ConversationLastUpdate {
        id: "u_hid",
        conv_type: "user",
        text: "Top secret bank password",
        msg_type: "webchat",
        ts: 2_000,
        msg_id: "m_hid",
        cli_msg_id: "c_hid",
    });
    let _ = db.set_message_hidden("u_hid", "m_hid", "c_hid", 2_000, true);
    db.set_conversation_last_raw("u_hid", "Top secret bank password", 2_000, "m_hid");

    let mut out = vec![json!({
        "id": "u_hid",
        "name": "An",
        "last": "Visible valid message",
        "lastTs": 1_000,
        "group": false,
    })];
    let registry = db.conversations();
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &registry,
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    assert_eq!(out[0]["last"], "Visible valid message");
    assert_ne!(out[0]["last"], "Top secret bank password");

    let mut derived_out = Vec::new();
    merge_thread_sources(MergeSourcesInput {
        out: &mut derived_out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &registry,
        db: &db,
        me_uid: "me1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    assert_eq!(derived_out.len(), 1);
    assert!(
        !derived_out[0]["last"]
            .as_str()
            .unwrap_or("")
            .contains("Top secret bank")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn thread_pin_change_is_fail_closed_lockout_triggers_and_server_pin_verifies_hidden() {
    let dir = std::env::temp_dir().join(format!("zaly-pin-lockout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = EngineContext::new_headless(dir.clone()).expect("ctx");
    ctx.db
        .switch_account_with_master_key(&dir, "1000888", &[0x33u8; 32])
        .expect("switch");

    set_thread_pin(&ctx, "t_locked", Some("1357")).expect("initial pin");
    assert!(
        set_thread_pin(&ctx, "t_locked", Some("9999")).is_err(),
        "overwriting existing PIN without current PIN verification must fail"
    );
    assert!(
        super::moderation::set_thread_pin_verified(&ctx, "t_locked", "0000", Some("9999")).is_err()
    );
    super::moderation::set_thread_pin_verified(&ctx, "t_locked", "1357", Some("2468"))
        .expect("verified PIN change");
    assert!(verify_thread_pin(&ctx, "t_locked", "2468"));

    ctx.db
        .remember_conversation("t_srv_hid", "Hidden", "", "user");
    ctx.db
        .set_conversation_flags("t_srv_hid", Some(true), None, None, None);
    let srv_md5 = encode_hex(&md5::Md5::digest(b"4321"));
    super::moderation::sync_server_hidden_pin_md5(&ctx, &srv_md5);
    assert!(verify_thread_pin(&ctx, "t_srv_hid", "4321"));

    // Server-hidden thread with no local pin_hash row MUST still reject unverified set_thread_pin
    // and wrong current_pin in set_thread_pin_verified.
    assert!(
        set_thread_pin(&ctx, "t_srv_hid", Some("9999")).is_err(),
        "server-hidden thread must require server PIN verification before setting local PIN"
    );
    assert!(
        super::moderation::set_thread_pin_verified(&ctx, "t_srv_hid", "0000", Some("9999"))
            .is_err()
    );
    super::moderation::set_thread_pin_verified(&ctx, "t_srv_hid", "4321", Some("9999"))
        .expect("verified overwrite using server hidden PIN");
    assert!(verify_thread_pin(&ctx, "t_srv_hid", "9999"));

    for _ in 0..5 {
        assert!(!verify_thread_pin(&ctx, "t_srv_hid", "0000"));
    }
    assert!(
        !verify_thread_pin(&ctx, "t_srv_hid", "9999"),
        "valid PIN must be rejected during lockout after 5 failures"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn group_history_and_preload_undo_require_matching_sender_and_skip_nonpositive_delete_ts() {
    let dir = std::env::temp_dir().join(format!("zaly-undo-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = EngineContext::new_headless(dir.clone()).expect("ctx");
    ctx.db
        .switch_account_with_master_key(&dir, "me_uid", &[0x55u8; 32])
        .expect("switch");
    ctx.ctx.lock().unwrap().uid = Some("me_uid".into());
    let guard = ctx.session_guard();

    ctx.db.cache_message(&CacheMessage {
        thread_id: "g_room",
        direction: "me",
        sender: "",
        sender_uid: "me_uid",
        text: "my message",
        ts: 1000,
        msg_id: Some("m_me"),
        cli_msg_id: Some("c_me"),
        msg_type: "webchat",
        content: "",
    });
    ctx.db.cache_message(&CacheMessage {
        thread_id: "g_room",
        direction: "them",
        sender: "Alice",
        sender_uid: "u_alice",
        text: "alice message",
        ts: 1001,
        msg_id: Some("m_alice"),
        cli_msg_id: Some("c_alice"),
        msg_type: "webchat",
        content: "",
    });

    // Peer Bob (u_bob) attempts to recall both me_uid's and Alice's messages, plus a ts<=0 delete.
    let bad_undo_me = json!({
        "uidFrom": "u_bob",
        "msgType": "chat.undo",
        "ts": 2000,
        "msgId": "u1",
        "cliMsgId": "cu1",
        "content": { "globalMsgId": "m_me", "cliMsgId": "c_me" }
    });
    let bad_undo_alice = json!({
        "uidFrom": "u_bob",
        "msgType": "chat.undo",
        "ts": 2001,
        "msgId": "u2",
        "cliMsgId": "cu2",
        "content": { "globalMsgId": "m_alice", "cliMsgId": "c_alice" }
    });
    let bad_delete_ts0 = json!({
        "uidFrom": "u_bob",
        "msgType": "chat.delete",
        "ts": 0,
        "content": { "globalMsgId": "m_me", "cliMsgId": "c_me" }
    });
    let _ = super::history::ingest_group_history_blocking(
        &ctx,
        &guard,
        "g_room",
        "me_uid",
        &[bad_undo_me.clone(), bad_undo_alice.clone(), bad_delete_ts0],
    );
    assert!(
        !ctx.db
            .is_message_recalled("g_room", Some("m_me"), Some("c_me"))
    );
    assert!(
        !ctx.db
            .is_message_recalled("g_room", Some("m_alice"), Some("c_alice"))
    );
    assert!(
        !ctx.db
            .is_message_deleted("g_room", Some("m_me"), Some("c_me"), 1000)
    );

    // Preload ingestion also rejects Bob recalling Alice's or self messages.
    let preload = vec![
        (
            json!({
                "uidFrom": "u_bob",
                "idTo": "g_room",
                "msgType": "chat.undo",
                "ts": 2002,
                "msgId": "u3",
                "cliMsgId": "cu3",
                "content": { "globalMsgId": "m_alice", "cliMsgId": "c_alice" }
            }),
            true,
            false,
        ),
        (
            json!({
                "uidFrom": "u_bob",
                "idTo": "g_room",
                "msgType": "chat.undo",
                "ts": 2003,
                "msgId": "u4",
                "cliMsgId": "cu4",
                "content": { "globalMsgId": "m_me", "cliMsgId": "c_me" }
            }),
            true,
            false,
        ),
    ];
    let _ = super::threads_enrich::ingest_preload_messages_blocking(
        &ctx,
        &guard,
        "me_uid",
        &HashMap::new(),
        preload,
    );
    assert!(
        !ctx.db
            .is_message_recalled("g_room", Some("m_me"), Some("c_me"))
    );
    assert!(
        !ctx.db
            .is_message_recalled("g_room", Some("m_alice"), Some("c_alice"))
    );

    // Authentic owner Alice recalling her own message succeeds.
    let valid_undo_alice = json!({
        "uidFrom": "u_alice",
        "msgType": "chat.undo",
        "ts": 2004,
        "msgId": "u5",
        "cliMsgId": "cu5",
        "content": { "globalMsgId": "m_alice", "cliMsgId": "c_alice" }
    });
    let _ = super::history::ingest_group_history_blocking(
        &ctx,
        &guard,
        "g_room",
        "me_uid",
        &[valid_undo_alice],
    );
    assert!(
        ctx.db
            .is_message_recalled("g_room", Some("m_alice"), Some("c_alice"))
    );
    assert!(
        !ctx.db
            .is_message_recalled("g_room", Some("m_me"), Some("c_me"))
    );

    let _ = std::fs::remove_dir_all(&dir);
}
