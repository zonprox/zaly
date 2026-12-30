//! Unit tests for realtime message dispatch, group/1-1 routing, receipts, typing, and reactions.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use zalo_domain::events::DomainEvent;
use zalo_storage::CacheMessage;

use super::dispatcher::{dispatch_chat, extract_quoted};
use super::runner::{build_urls, is_session_expired};
use crate::context::EngineContext;
use crate::event_bus::EventRx;

static SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) struct TempDir(pub(super) PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "zalo-engine-live-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn ctx_with_events() -> (EngineContext, EventRx, TempDir) {
    let dir = TempDir::new("ctx");
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = EngineContext::new_with_event_tx(dir.0.clone(), tx).expect("new_with_event_tx");
    ctx.ctx.lock().unwrap().uid = Some("me1".into());
    (ctx, rx, dir)
}

#[test]
fn build_urls_uses_pc_version_and_filters_empty() {
    let urls = build_urls(&[
        "wss://chat.zalo.me/".to_string(),
        "  ".to_string(),
        " wss://ws.chat.zalo.me ".to_string(),
        "wss://evil.example/".to_string(),
        "ws://chat.zalo.me/".to_string(),
    ]);
    assert_eq!(urls.len(), 2);
    assert!(urls[0].starts_with("wss://chat.zalo.me/?zpw_ver=690&zpw_type=23&t="));
    assert!(urls[1].starts_with("wss://ws.chat.zalo.me/?zpw_ver=690&zpw_type=23&t="));
}

#[test]
fn extract_quoted_finds_uid() {
    let raw = r#""uid":"1000000000000000004", "ts": "1793240667250", "isPC":0"#;
    assert_eq!(
        extract_quoted(raw, "uid").as_deref(),
        Some("1000000000000000004")
    );
    assert!(extract_quoted("không có", "uid").is_none());
}

#[test]
fn incoming_message_is_cached_and_emitted() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let v = json!({"data": {"msgs": [{
        "uidFrom": "friend1",
        "idTo": "0",
        "msgType": "webchat",
        "content": "xin chào",
        "ts": "1700000000000",
        "msgId": "m1",
        "dName": "An",
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("must emit MessageReceived") {
        DomainEvent::MessageReceived {
            thread_id,
            from_me,
            text,
            sender,
            ts,
            msg_type,
            content_raw,
            ..
        } => {
            assert_eq!(thread_id, "friend1");
            assert!(!from_me);
            assert_eq!(text, "xin chào");
            assert_eq!(sender, "An");
            assert_eq!(ts, 1_700_000_000_000);
            assert_eq!(msg_type, "webchat");
            assert_eq!(content_raw, "xin chào");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let page = ctx.db.history("friend1", None, None, 10).expect("history");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].from, "them");
    assert_eq!(page[0].text, "xin chào");

    let row = ctx
        .db
        .conversations()
        .into_iter()
        .find(|r| r.id == "friend1")
        .expect("registry row");
    assert_eq!(row.unread, 1);
}

#[test]
fn own_message_is_cached_and_emitted_without_bumping_unread() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let v = json!({"data": {"msgs": [{
        "uidFrom": "0",
        "idTo": "friend1",
        "msgType": "webchat",
        "content": "tôi gửi từ điện thoại",
        "ts": "1700000001000",
        "msgId": "m2",
        "dName": "Tôi",
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("must emit MessageReceived") {
        DomainEvent::MessageReceived {
            thread_id,
            from_me,
            text,
            ..
        } => {
            assert_eq!(thread_id, "friend1");
            assert!(from_me);
            assert_eq!(text, "tôi gửi từ điện thoại");
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let page = ctx.db.history("friend1", None, None, 10).expect("history");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].from, "me");
    let row = ctx
        .db
        .conversations()
        .into_iter()
        .find(|r| r.id == "friend1")
        .expect("registry row");
    assert_eq!(row.unread, 0);
}

#[test]
fn group_push_is_cached_under_group_thread_not_sender() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let v = json!({"data": {"msgs": [{
        "uidFrom": "1000000000000000001",
        "idTo": "2000000000000000001",
        "msgKey": "group/2000000000000000001",
        "msgType": "webchat",
        "content": "họp lúc 9h",
        "ts": "1700000002000",
        "msgId": "m3",
        "cliMsgId": "c3",
        "dName": "Bình",
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("must emit MessageReceived") {
        DomainEvent::MessageReceived {
            thread_id,
            from_me,
            sender,
            ..
        } => {
            assert_eq!(thread_id, "2000000000000000001");
            assert!(!from_me);
            assert_eq!(sender, "Bình");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let page = ctx
        .db
        .history("2000000000000000001", None, None, 10)
        .expect("history");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].sender, "Bình");
    assert!(
        ctx.db
            .history("1000000000000000001", None, None, 10)
            .unwrap()
            .is_empty()
    );
    let row = ctx
        .db
        .conversations()
        .into_iter()
        .find(|r| r.id == "2000000000000000001")
        .expect("group row");
    assert_eq!(row.conv_type, "group");
    assert!(ctx.db.group_ids().contains("2000000000000000001"));
}

#[test]
fn group_push_known_registry_routes_by_idto_without_msgkey() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    ctx.db.merge_group_ids(&["2000000000000000001".to_string()]);
    let v = json!({"data": {"msgs": [{
        "uidFrom": "0",
        "idTo": "2000000000000000001",
        "msgType": "webchat",
        "content": "mình gửi vào nhóm",
        "ts": "1700000003000",
        "msgId": "m4",
    }]}});
    dispatch_chat(&ctx, "me1", &v);
    match rx.try_recv().expect("must emit MessageReceived") {
        DomainEvent::MessageReceived {
            thread_id, from_me, ..
        } => {
            assert_eq!(thread_id, "2000000000000000001");
            assert!(from_me);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    assert_eq!(
        ctx.db
            .history("2000000000000000001", None, None, 10)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn onetoone_push_with_long_numeric_uid_not_misrouted() {
    let (ctx, mut _rx, _dir) = ctx_with_events();
    let v = json!({"data": {"msgs": [{
        "uidFrom": "1000000000000000001",
        "idTo": "me1",
        "msgType": "webchat",
        "content": "chào bạn",
        "ts": "1700000004000",
        "msgId": "m5",
        "dName": "Long",
    }]}});
    dispatch_chat(&ctx, "me1", &v);
    let page = ctx
        .db
        .history("1000000000000000001", None, None, 10)
        .unwrap();
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].sender, "Long");
    assert!(!ctx.db.group_ids().contains("1000000000000000001"));
}

#[test]
fn typing_action_emits_thread() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let v = json!({"data": {"actions": [{
        "act_type": "typing",
        "data": r#""uid":"friend1", "ts": "1793240667250", "isPC":0"#,
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("must emit Typing") {
        DomainEvent::Typing { thread_id, .. } => assert_eq!(thread_id, "friend1"),
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn delivered_and_seen_emit_thread_ts() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let v = json!({"data": {
        "delivereds": [{"idTo": "friend1", "ts": "111"}],
        "seens": [{"uidFrom": "friend2", "ts": "222"}],
    }});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("delivered") {
        DomainEvent::MessageReceipt {
            thread_id,
            seen,
            ts,
            ..
        } => {
            assert!(!seen);
            assert_eq!(thread_id, "friend1");
            assert_eq!(ts, 111);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    match rx.try_recv().expect("seen") {
        DomainEvent::MessageReceipt {
            thread_id,
            seen,
            ts,
            ..
        } => {
            assert!(seen);
            assert_eq!(thread_id, "friend2");
            assert_eq!(ts, 222);
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn delete_action_removes_target_and_skips_notice() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    assert!(ctx.db.cache_message(&CacheMessage {
        thread_id: "friend1",
        direction: "them",
        sender: "An",
        sender_uid: "",
        text: "tin bị xoá",
        ts: 1_000,
        msg_id: Some("8434473835257"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        content: "",
    }));
    let v = json!({"data": {"msgs": [{
        "uidFrom": "friend1",
        "idTo": "0",
        "msgType": "chat.delete",
        "content": [{
            "actionType": 0,
            "clientDelMsgId": 987654321,
            "globalDelMsgId": 8434473835257i64,
            "type": 1,
            "uidFrom": 1,
            "uidTo": 2
        }],
        "ts": "1700000002000",
        "msgId": "d1",
        "dName": "An",
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("chat.delete must emit MessageDeleted") {
        DomainEvent::MessageDeleted { thread_id, ids } => {
            assert_eq!(thread_id, "friend1");
            assert!(ids.iter().any(|v| v == "8434473835257"));
            assert!(ids.iter().any(|v| v == "987654321"));
        }
        other => panic!("unexpected event: {other:?}"),
    }
    assert!(rx.try_recv().is_err());
    let page = ctx.db.history("friend1", None, None, 10).expect("history");
    assert!(page.is_empty());
    assert_eq!(ctx.db.thread_message_count("friend1"), 0);
}

#[test]
fn reaction_object_content_and_numeric_ids_are_normalized() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    assert!(ctx.db.cache_message(&CacheMessage {
        thread_id: "111",
        direction: "them",
        sender: "An",
        sender_uid: "",
        text: "tin",
        ts: 1_000,
        msg_id: Some("12345"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        content: "",
    }));
    let v = json!({"data": {"reacts": [{
        "uidFrom": 111,
        "idTo": 0,
        "content": {"rIcon": "❤", "rType": 5, "rMsg": [{"gMsgID": 12345}]},
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("must emit MessageReaction") {
        DomainEvent::MessageReaction {
            thread_id,
            msg_id,
            icon,
            uid,
            removed,
            ..
        } => {
            assert_eq!(thread_id, "111");
            assert_eq!(msg_id, "12345");
            assert_eq!(icon, "❤");
            assert_eq!(uid, "111");
            assert!(!removed);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let page = ctx.db.history("111", None, None, 10).expect("history");
    assert_eq!(
        page[0].reactions.get("❤").map(Vec::as_slice),
        Some(&["111".to_string()][..])
    );
}

#[test]
fn reaction_ws_preserves_custom_unicode_and_resolves_all_official_rtypes() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    assert!(ctx.db.cache_message(&CacheMessage {
        thread_id: "friend1",
        direction: "them",
        sender: "An",
        sender_uid: "",
        text: "hello",
        ts: 1_000,
        msg_id: Some("9001"),
        cli_msg_id: Some("c9001"),
        msg_type: "webchat",
        content: "",
    }));

    let custom = json!({"data": {"reactGroups": [{
        "uidFrom": "222",
        "idTo": "friend1",
        "msgId": "act_custom_1",
        "content": {"rIcon": "🔥", "rType": 1772680, "rMsg": [{"gMsgID": 9001, "cMsgID": "c9001"}]},
    }]}});
    dispatch_chat(&ctx, "me1", &custom);

    match rx.try_recv().expect("custom unicode MessageReaction") {
        DomainEvent::MessageReaction {
            icon,
            removed,
            msg_id,
            ..
        } => {
            assert_eq!(msg_id, "9001");
            assert_eq!(icon, "🔥");
            assert!(!removed);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let official_cases = [
        ("act_off_84", 84_i64, ":christmas_tree:"),
        ("act_off_120", 120_i64, "/-rose"),
        ("act_off_133", 133_i64, "/-loveu"),
    ];
    for (aid, rt, expected_icon) in official_cases {
        let v = json!({"data": {"reactGroups": [{
            "uidFrom": "333",
            "idTo": "friend1",
            "msgId": aid,
            "content": {"rIcon": "", "rType": rt, "rMsg": [{"gMsgID": 9001, "cMsgID": "c9001"}]},
        }]}});
        dispatch_chat(&ctx, "me1", &v);
        match rx.try_recv().expect("official rType MessageReaction") {
            DomainEvent::MessageReaction { icon, removed, .. } => {
                assert_eq!(icon, expected_icon);
                assert!(!removed);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    let page = ctx.db.history("friend1", None, None, 10).expect("history");
    assert_eq!(
        page[0].reactions.get("🔥").map(Vec::as_slice),
        Some(&["222".to_string()][..])
    );
    assert_eq!(
        page[0].reactions.get(":christmas_tree:").map(Vec::as_slice),
        Some(&["333".to_string()][..])
    );
    assert_eq!(
        page[0].reactions.get("/-rose").map(Vec::as_slice),
        Some(&["333".to_string()][..])
    );
    assert_eq!(
        page[0].reactions.get("/-loveu").map(Vec::as_slice),
        Some(&["333".to_string()][..])
    );
}

#[test]
fn actionlist_message_is_decoded_and_emits_pin() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let content = json!({
        "action": "msginfo.actionlist",
        "description": "",
        "params": json!({
            "msg": {"vi": "%1$s đã ghim tin nhắn %2$s."},
            "highLightsV2": [{"dpn": "Dô La"}, {"dpn": "gì thế ku?"}]
        }).to_string()
    });
    let v = json!({"data": {"msgs": [{
        "uidFrom": "friend1",
        "idTo": "0",
        "msgType": "webchat",
        "content": content,
        "ts": "1700000003000",
        "msgId": "p1",
        "dName": "An",
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("message") {
        DomainEvent::MessageReceived { text, .. } => {
            assert_eq!(text, "Dô La đã ghim tin nhắn gì thế ku.");
        }
        other => panic!("unexpected event: {other:?}"),
    }
    match rx.try_recv().expect("pin event") {
        DomainEvent::PinUpdated { thread_id } => assert_eq!(thread_id, "friend1"),
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn session_expired_only_on_code_600() {
    assert!(is_session_expired(&json!({"error_code": 600})));
    assert!(!is_session_expired(&json!({"error_code": 0})));
    assert!(!is_session_expired(&json!({"error_code": "600"})));
    assert!(!is_session_expired(&json!({"data": {}})));
}

#[test]
fn clear_unreads_ws_payload_clears_db_unread_and_emits_events() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    ctx.db.bump_unread("friend1", 100);
    ctx.db.bump_unread("998877", 200);

    let v = json!({
        "data": {
            "clearUnreads": [
                "friend1",
                {"groupId": "g998877"}
            ],
            "controls": [{
                "content": {
                    "act_type": "clear_unreads",
                    "data": {"threadIds": ["friend3", "friend1"]}
                }
            }]
        }
    });
    dispatch_chat(&ctx, "me1", &v);

    let mut cleared = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let DomainEvent::UnreadCleared { thread_id } = ev {
            cleared.push(thread_id);
        }
    }
    assert_eq!(
        cleared,
        vec![
            "friend1".to_string(),
            "998877".to_string(),
            "friend3".to_string()
        ]
    );
}

#[test]
fn cross_thread_delete_recall_and_reaction_tampering_are_blocked() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    assert!(ctx.db.cache_message(&CacheMessage {
        thread_id: "victim_thread",
        direction: "me",
        sender: "Me",
        sender_uid: "me1",
        text: "secret message",
        ts: 1_000,
        msg_id: Some("m_secret_1"),
        cli_msg_id: Some("c_secret_1"),
        msg_type: "webchat",
        content: "",
    }));
    ctx.msg_caches
        .put_older_page_cache("victim_thread", 1_000, vec![Default::default()]);

    // Attacker in another thread tries to delete, recall, and react on victim's msgId.
    let attack = json!({"data": {
        "reacts": [{
            "uidFrom": "attacker",
            "idTo": "0",
            "msgId": "act_atk_1",
            "content": {"rIcon": "🔥", "rType": 5, "rMsg": [{"gMsgID": "m_secret_1"}]},
        }],
        "msgs": [
            {
                "uidFrom": "attacker",
                "idTo": "0",
                "msgType": "chat.delete",
                "content": [{"globalDelMsgId": "m_secret_1", "destId": "victim_thread"}],
                "ts": "2000",
                "msgId": "d_atk",
            },
            {
                "uidFrom": "attacker",
                "idTo": "0",
                "msgType": "chat.undo",
                "content": {"globalMsgId": "m_secret_1", "cliMsgId": "c_secret_1"},
                "ts": "2001",
                "msgId": "u_atk",
            },
            {
                "uidFrom": "attacker",
                "idTo": "victim_thread",
                "msgKey": "group/victim_thread",
                "msgType": "chat.undo",
                "content": {"globalMsgId": "m_secret_1", "cliMsgId": "c_secret_1"},
                "ts": "2002",
                "msgId": "u_atk2",
            }
        ]
    }});
    dispatch_chat(&ctx, "me1", &attack);

    let hist = ctx
        .db
        .history("victim_thread", None, None, 10)
        .expect("victim history");
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].msg_type, "webchat");
    assert_eq!(hist[0].text, "secret message");
    assert!(hist[0].reactions.is_empty());

    // Verify remote delete in victim_thread invalidates MessagingCaches.
    let self_del = json!({"data": {"msgs": [{
        "uidFrom": "me1",
        "idTo": "victim_thread",
        "msgType": "chat.delete",
        "content": [{"globalDelMsgId": "m_secret_1", "destId": "victim_thread"}],
        "ts": "3000",
        "msgId": "d_self",
    }]}});
    dispatch_chat(&ctx, "me1", &self_del);
    assert!(
        ctx.msg_caches
            .get_older_page_cache("victim_thread", 1_000)
            .is_none()
    );
    while rx.try_recv().is_ok() {}
}

#[test]
fn plain_text_peer_messages_never_emit_friends_changed_or_pin_updated() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let v = json!({"data": {"msgs": [
        {
            "uidFrom": "peer1",
            "idTo": "me1",
            "msgType": "webchat",
            "content": "chúng ta đã trở thành bạn bè msginfo.actionlist pin",
            "ts": "1700000005000",
            "msgId": "m_spoof_1",
            "dName": "Peer",
        }
    ]}});
    dispatch_chat(&ctx, "me1", &v);

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, DomainEvent::MessageReceived { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, DomainEvent::FriendsChanged { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, DomainEvent::PinUpdated { .. }))
    );
}

#[test]
fn dispatch_chat_fails_closed_on_mismatched_or_cleared_uid() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let v = json!({"data": {"msgs": [{
        "uidFrom": "friend1",
        "idTo": "0",
        "msgType": "webchat",
        "content": "stale account message",
        "ts": "1700000009000",
        "msgId": "m_stale_1",
    }]}});

    // Mismatched `me_uid` must be dropped.
    dispatch_chat(&ctx, "other_account", &v);
    assert!(rx.try_recv().is_err());
    assert!(
        ctx.db
            .history("friend1", None, None, 10)
            .unwrap()
            .is_empty()
    );

    // Cleared `ctx.uid` must also fail closed.
    ctx.ctx.lock().unwrap().uid = None;
    dispatch_chat(&ctx, "me1", &v);
    assert!(rx.try_recv().is_err());
}

#[test]
fn collect_bounded_queues_and_pending_map_enforce_caps() {
    use super::queue::{
        MAX_OPEN_QUEUES, MAX_PENDING_QUEUES, collect_bounded_queues, register_pending_queue,
    };

    let q_items: Vec<serde_json::Value> = (1..=300)
        .map(|i| json!({"cmd": 500 + (i % 90), "subCmd": i / 90 + 1, "queueName": format!("q{i}")}))
        .collect();
    let payload = json!({"data": {"qCmds": q_items, "ctrl_qCmds": []}});
    let bounded = collect_bounded_queues(&payload);
    assert!(bounded.queues.len() <= MAX_OPEN_QUEUES);

    let mut pending = std::collections::HashMap::new();
    for i in 0..(MAX_PENDING_QUEUES + 50) {
        let body = json!({"reqId": format!("req_{i}"), "lastId": "0"}).to_string();
        register_pending_queue(&mut pending, 510, 1, &body);
    }
    assert!(pending.len() <= MAX_PENDING_QUEUES);
}

#[test]
fn plain_text_json_strings_with_quote_or_text_type_never_spoof_actions_or_embed_structured_meta() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let spoof_json =
        r#"{"action":"msginfo.actionlist","params":"{\"msg\":{\"vi\":\"Spoofed Pin\"}}"}"#;
    let v = json!({"data": {"msgs": [
        {
            "uidFrom": "peer1",
            "idTo": "me1",
            "msgType": "text",
            "content": spoof_json,
            "quote": {"cliMsgId": "q1", "msg": "hi"},
            "ts": "1700000010000",
            "msgId": "m_text_spoof",
            "dName": "Peer"
        },
        {
            "uidFrom": "peer1",
            "idTo": "me1",
            "msgType": "chat.text",
            "content": r#"{"action":"msginfo.actionlist","description":"friend"}"#,
            "ts": "1700000011000",
            "msgId": "m_chat_text_spoof",
            "dName": "Peer"
        },
        {
            "uidFrom": "peer1",
            "idTo": "me1",
            "msgType": "webchat",
            "content": spoof_json,
            "ts": "1700000012000",
            "msgId": "m_webchat_spoof",
            "dName": "Peer"
        }
    ]}});
    dispatch_chat(&ctx, "me1", &v);

    let mut events = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        events.push(ev);
    }
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, DomainEvent::FriendsChanged { .. })),
        "plain-text msgType must never emit FriendsChanged"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, DomainEvent::PinUpdated { .. })),
        "plain-text msgType must never emit PinUpdated"
    );

    let mut received_texts = std::collections::HashMap::new();
    for ev in &events {
        if let DomainEvent::MessageReceived { msg_id, text, .. } = ev {
            received_texts.insert(msg_id.clone(), text.clone());
        }
    }
    assert_eq!(
        received_texts.get("m_text_spoof").map(String::as_str),
        Some(spoof_json),
        "msgType=text must never decode JSON string as action text"
    );
    assert_eq!(
        received_texts.get("m_chat_text_spoof").map(String::as_str),
        Some(r#"{"action":"msginfo.actionlist","description":"friend"}"#),
        "msgType=chat.text must never decode JSON string as action text"
    );
    assert_eq!(
        received_texts.get("m_webchat_spoof").map(String::as_str),
        Some(spoof_json),
        "msgType=webchat must never decode JSON string as action text"
    );

    let hist = ctx.db.history("peer1", None, None, 10).unwrap();
    assert_eq!(hist.len(), 3);
    assert_eq!(hist[0].text, spoof_json);
    let parsed: serde_json::Value =
        serde_json::from_str(&hist[0].content).expect("quoted JSON wrapper");
    assert_eq!(
        parsed.get("text").and_then(serde_json::Value::as_str),
        Some(spoof_json)
    );
    assert!(
        parsed.get("action").is_none(),
        "plain-text JSON string must not inject top-level structured action keys"
    );
    assert_eq!(hist[2].content, spoof_json);
}

#[test]
fn clear_unread_info_and_clear_unread_msg_control_clear_db_and_emit() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    for tid in ["u_top", "u_nested", "u_ctrl"] {
        ctx.db.bump_unread(tid, 500);
    }

    let v = json!({
        "data": {
            "clearUnreadInfo": r#"[{"threadId":"u_top"}]"#,
            "data": {
                "clearUnreadInfo": {"groupIds": ["g_u_nested", "u_nested"]}
            },
            "controls": [{
                "content": {
                    "act_type": "clear_unread_msg",
                    "data": r#"{"threadIds":["u_ctrl","u_top"]}"#
                }
            }]
        }
    });
    dispatch_chat(&ctx, "me1", &v);

    let mut cleared = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let DomainEvent::UnreadCleared { thread_id } = ev {
            cleared.push(thread_id);
        }
    }
    assert!(cleared.contains(&"u_top".to_string()));
    assert!(cleared.contains(&"u_nested".to_string()));
    assert!(cleared.contains(&"u_ctrl".to_string()));
    // Deduplicated per frame.
    assert_eq!(cleared.iter().filter(|id| *id == "u_top").count(), 1);
    for conv in ctx.db.conversations() {
        if matches!(conv.id.as_str(), "u_top" | "u_nested" | "u_ctrl") {
            assert_eq!(conv.unread, 0);
        }
    }
}

#[test]
fn seen_msgs_and_self_seen_controls_clear_unread_for_one_to_one_and_group() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    ctx.db.bump_unread("peer_1", 1000);
    ctx.db.bump_unread("887766", 1000);
    ctx.db.bump_unread("peer_ctrl", 1000);
    ctx.db.bump_unread("peer_other", 1000);

    let v = json!({
        "data": {
            "seenMsgs": [
                { "uidFrom": "me1", "idTo": "peer_1", "msgId": "101", "ts": "2000" },
                { "groupId": "g887766", "seenUids": ["me1"], "msgId": "202", "ts": "2001" },
                { "uidFrom": "peer_other", "idTo": "me1", "msgId": "303", "ts": "2002" }
            ],
            "controls": [{
                "content": {
                    "act_type": "seen",
                    "data": { "fromUid": "me1", "threadId": "peer_ctrl", "msgId": "404" }
                }
            }]
        }
    });
    dispatch_chat(&ctx, "me1", &v);

    let mut cleared = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let DomainEvent::UnreadCleared { thread_id } = ev {
            cleared.push(thread_id);
        }
    }
    assert_eq!(
        cleared,
        vec![
            "peer_1".to_string(),
            "887766".to_string(),
            "peer_ctrl".to_string()
        ]
    );
    let unread_of = |tid: &str| {
        ctx.db
            .conversations()
            .into_iter()
            .find(|c| c.id == tid)
            .map(|c| c.unread)
            .unwrap_or(-1)
    };
    assert_eq!(unread_of("peer_1"), 0);
    assert_eq!(unread_of("887766"), 0);
    assert_eq!(unread_of("peer_ctrl"), 0);
    assert_eq!(unread_of("peer_other"), 1);
}
