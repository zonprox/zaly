//! Additional unit tests for OA/ZNS dispatch, multi-device sync, queue pagination, and keepalives.

use std::collections::HashMap;
use std::time::{Duration, UNIX_EPOCH};

use serde_json::{Value, json};
use zalo_domain::events::DomainEvent;
use zalo_storage::{CacheMessage, ConversationLastUpdate};

use super::dispatcher::{dispatch_chat, is_replay_ws_frame};
use super::queue::{
    MAX_OPEN_QUEUES, QueueReq, collect_queues_for_open, next_queue_page, register_pending_queue,
};
use super::runner::{server_heartbeat_secs, wall_clock_jumped_from_sleep};
use super::tests::ctx_with_events;

#[test]
fn page_msgs_oa_notification_is_cached_marked_oa_and_emitted() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let v = json!({"data": {"pageMsgs": [{
        "uidFrom": "2159126269039524874",
        "idTo": "me1",
        "msgType": "chat.webcontent",
        "content": {
            "title": "Thời tiết hôm nay",
            "description": "TP.HCM nắng đẹp 32°C"
        },
        "ts": "1796579999000",
        "msgId": "oa_m1",
        "dName": "Thời Tiết",
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("pageMsgs must emit MessageReceived") {
        DomainEvent::MessageReceived {
            thread_id,
            from_me,
            text,
            ..
        } => {
            assert_eq!(thread_id, "2159126269039524874");
            assert!(!from_me);
            assert_eq!(text, "TP.HCM nắng đẹp 32°C");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let row = ctx
        .db
        .conversations()
        .into_iter()
        .find(|r| r.id == "2159126269039524874")
        .expect("OA conversation");
    assert_eq!(row.conv_type, "oa");
    assert_eq!(row.unread, 1);
}

#[test]
fn own_group_call_and_ended_notice_are_emitted_without_bumping_unread() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    ctx.db.merge_group_ids(&["559422071561687871".to_string()]);
    let v = json!({"data": {"groupMsgs": [
        {
            "uidFrom": "0",
            "idTo": "559422071561687871",
            "msgType": "chat.recommended",
            "content": {
                "action": "recommened.groupcall",
                "title": "sendGroupCallMessage",
                "description": "Cuộc gọi nhóm",
                "params": "{\"callId\":1051743106,\"type\":1}"
            },
            "ts": "1796580001000",
            "msgId": "gc1"
        },
        {
            "uidFrom": "0",
            "idTo": "559422071561687871",
            "msgType": "webchat",
            "content": {
                "action": "msginfo.actionlist",
                "params": "{\"msg\":{\"vi\":\"Cuộc gọi nhóm đã kết thúc\"}}"
            },
            "ts": "1796580015000",
            "msgId": "gc2"
        }
    ]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("groupcall emit") {
        DomainEvent::MessageReceived {
            thread_id,
            from_me,
            msg_type,
            ..
        } => {
            assert_eq!(thread_id, "559422071561687871");
            assert!(from_me);
            assert_eq!(msg_type, "chat.recommended");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    match rx.try_recv().expect("group call ended emit") {
        DomainEvent::MessageReceived {
            thread_id,
            from_me,
            text,
            ..
        } => {
            assert_eq!(thread_id, "559422071561687871");
            assert!(from_me);
            assert_eq!(text, "Cuộc gọi nhóm đã kết thúc");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let row = ctx
        .db
        .conversations()
        .into_iter()
        .find(|r| r.id == "559422071561687871")
        .expect("group row");
    assert_eq!(row.unread, 0);
}

#[test]
fn next_queue_page_follows_more_until_done_or_same_cursor() {
    let mut pending = HashMap::new();
    pending.insert(
        "req_0".to_string(),
        QueueReq {
            cmd: 511,
            sub: 1,
            page: 0,
            last_id: "0".to_string(),
            pre_ids: Vec::new(),
        },
    );
    let mut nreq = 1u32;
    let resp = json!({
        "data": {
            "reqId": "req_0",
            "more": 1,
            "lastActionId": "9001"
        }
    });
    let (cmd, sub, body) =
        next_queue_page(&mut pending, &resp, &mut nreq).expect("should paginate when more=1");
    assert_eq!((cmd, sub), (511, 1));
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(parsed["first"], false);
    assert_eq!(parsed["lastId"], "9001");
    assert_eq!(parsed["reqId"], "req_1");

    let dup = json!({
        "data": {
            "reqId": "req_1",
            "more": 1,
            "lastActionId": "9001"
        }
    });
    assert!(next_queue_page(&mut pending, &dup, &mut nreq).is_none());
}

#[test]
fn register_pending_queue_tracks_ws_out_old_messages_for_pagination() {
    let mut pending = HashMap::new();
    let body = json!({
        "first": true,
        "reqId": "old_510_12345",
        "lastId": "0",
        "preIds": []
    })
    .to_string();
    register_pending_queue(&mut pending, 510, 1, &body);
    assert!(pending.contains_key("old_510_12345"));

    let mut nreq = 0u32;
    let resp = json!({
        "data": {
            "reqId": "old_510_12345",
            "more": 1,
            "lastActionId": "777001"
        }
    });
    let (cmd, sub, next_body) =
        next_queue_page(&mut pending, &resp, &mut nreq).expect("should pull page 2 for 510");
    assert_eq!((cmd, sub), (510, 1));
    let parsed: Value = serde_json::from_str(&next_body).unwrap();
    assert_eq!(parsed["first"], false);
    assert_eq!(parsed["lastId"], "777001");
}

#[test]
fn cloud_delete_from_phone_routes_to_cloud_thread_and_updates_preview() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    ctx.db.cache_message(&CacheMessage {
        thread_id: "4511173271240897382",
        direction: "me",
        sender: "",
        sender_uid: "",
        text: "Ảnh giữ lại",
        ts: 1_000,
        msg_id: Some("111"),
        cli_msg_id: Some("c111"),
        msg_type: "chat.photo",
        content: "",
    });
    ctx.db.cache_message(&CacheMessage {
        thread_id: "4511173271240897382",
        direction: "me",
        sender: "",
        sender_uid: "",
        text: "[Ảnh]",
        ts: 2_000,
        msg_id: Some("8569173676584"),
        cli_msg_id: Some("1796583196492"),
        msg_type: "chat.photo",
        content: "",
    });
    ctx.db.update_conversation_last(ConversationLastUpdate {
        id: "4511173271240897382",
        conv_type: "cloud",
        text: "[Ảnh]",
        msg_type: "chat.photo",
        ts: 2_000,
        msg_id: "8569173676584",
        cli_msg_id: "1796583196492",
    });

    let v = json!({"data": {"msgs": [{
        "uidFrom": "me1",
        "idTo": "4511173271240897382",
        "msgType": "chat.delete",
        "content": [{
            "type": 1,
            "actionType": 0,
            "uidFrom": "me1",
            "uidTo": 4511173271240897382i64,
            "clientDelMsgId": 1796583196492i64,
            "globalDelMsgId": 8569173676584i64,
            "destId": 4511173271240897382i64
        }],
        "ts": "1796583225157",
        "msgId": "8569173786254",
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("must emit MessageDeleted for Cloud") {
        DomainEvent::MessageDeleted { thread_id, .. } => {
            assert_eq!(thread_id, "4511173271240897382");
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let hist = ctx
        .db
        .history("4511173271240897382", None, None, 10)
        .unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].msg_id, "111");
    let conv = ctx
        .db
        .conversations()
        .into_iter()
        .find(|c| c.id == "4511173271240897382")
        .expect("Cloud conv");
    assert_eq!(conv.last_text, "Ảnh giữ lại");
}

#[test]
fn own_message_from_other_device_clears_unread_and_emits_me() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    ctx.db
        .set_setting("me_global", "ME_GLOBAL_32CHARS_00000000000000");

    let incoming = json!({"data": {"msgs": [{
        "uidFrom": "friend1",
        "idTo": "me1",
        "msgType": "webchat",
        "content": "bạn ơi",
        "ts": "1700000010000",
        "msgId": "in_1",
        "dName": "An",
    }]}});
    dispatch_chat(&ctx, "me1", &incoming);
    let _ = rx.try_recv().expect("incoming event");
    let u1 = ctx
        .db
        .conversations()
        .into_iter()
        .find(|c| c.id == "friend1")
        .unwrap()
        .unread;
    assert_eq!(u1, 1);

    let reply_uid = json!({"data": {"msgs": [{
        "uidFrom": "me1",
        "idTo": "friend1",
        "msgType": "webchat",
        "content": "mình đây",
        "ts": "1700000020000",
        "msgId": "out_1",
        "dName": "Tôi",
    }]}});
    dispatch_chat(&ctx, "", &reply_uid);
    match rx.try_recv().expect("emit own message") {
        DomainEvent::MessageReceived {
            thread_id, from_me, ..
        } => {
            assert_eq!(thread_id, "friend1");
            assert!(from_me);
        }
        other => panic!("unexpected event: {other:?}"),
    }
    let u2 = ctx
        .db
        .conversations()
        .into_iter()
        .find(|c| c.id == "friend1")
        .unwrap()
        .unread;
    assert_eq!(u2, 0);

    let incoming2 = json!({"data": {"msgs": [{
        "uidFrom": "friend1",
        "idTo": "me1",
        "msgType": "webchat",
        "content": "ok chưa?",
        "ts": "1700000030000",
        "msgId": "in_2",
        "dName": "An",
    }]}});
    dispatch_chat(&ctx, "me1", &incoming2);
    let _ = rx.try_recv().expect("incoming2");
    assert_eq!(
        ctx.db
            .conversations()
            .into_iter()
            .find(|c| c.id == "friend1")
            .unwrap()
            .unread,
        1
    );

    let reply_zero = json!({"data": {"msgs": [{
        "uidFrom": "0",
        "idTo": "friend1",
        "msgType": "webchat",
        "content": "ok rồi",
        "ts": "1700000040000",
        "msgId": "out_2",
    }]}});
    dispatch_chat(&ctx, "me1", &reply_zero);
    match rx.try_recv().expect("emit own message zero") {
        DomainEvent::MessageReceived { from_me, .. } => assert!(from_me),
        other => panic!("unexpected event: {other:?}"),
    }
    assert_eq!(
        ctx.db
            .conversations()
            .into_iter()
            .find(|c| c.id == "friend1")
            .unwrap()
            .unread,
        0
    );

    let incoming3 = json!({"data": {"msgs": [{
        "uidFrom": "friend1",
        "idTo": "me1",
        "msgType": "webchat",
        "content": "ping",
        "ts": "1700000050000",
        "msgId": "in_3",
        "dName": "An",
    }]}});
    dispatch_chat(&ctx, "me1", &incoming3);
    let _ = rx.try_recv().expect("incoming3");
    assert_eq!(
        ctx.db
            .conversations()
            .into_iter()
            .find(|c| c.id == "friend1")
            .unwrap()
            .unread,
        1
    );

    let reply_global = json!({"data": {"msgs": [{
        "uidFrom": "ME_GLOBAL_32CHARS_00000000000000",
        "idTo": "friend1",
        "msgType": "webchat",
        "content": "pong",
        "ts": "1700000060000",
        "msgId": "out_3",
    }]}});
    dispatch_chat(&ctx, "me1", &reply_global);
    match rx.try_recv().expect("emit own message global") {
        DomainEvent::MessageReceived { from_me, .. } => assert!(from_me),
        other => panic!("unexpected event: {other:?}"),
    }
    assert_eq!(
        ctx.db
            .conversations()
            .into_iter()
            .find(|c| c.id == "friend1")
            .unwrap()
            .unread,
        0
    );
}

#[test]
fn incoming_ws_message_preserves_mentions_in_content() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let v = json!({"data": {"groupMsgs": [{
        "uidFrom": "u2",
        "idTo": "g99",
        "msgType": "webchat",
        "content": "Chào @An họp nhé",
        "mentions": [{"uid": "me1", "pos": 5, "len": 3, "type": 0}],
        "ts": "1700000090000",
        "msgId": "gm1",
        "dName": "Bình",
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("emit group mention") {
        DomainEvent::MessageReceived { content_raw, .. } => {
            let ev_content: Value = serde_json::from_str(&content_raw).unwrap();
            assert_eq!(ev_content["mentions"][0]["uid"], "me1");
            assert_eq!(ev_content["mentions"][0]["pos"], 5);
            assert_eq!(ev_content["mentions"][0]["len"], 3);
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let hist = ctx.db.history("g99", None, None, 10).unwrap();
    assert_eq!(hist.len(), 1);
    let db_content: Value = serde_json::from_str(&hist[0].content).unwrap();
    assert_eq!(db_content["mentions"][0]["uid"], "me1");
}

#[test]
fn server_heartbeat_secs_parses_ms_and_clamps() {
    assert_eq!(
        server_heartbeat_secs(&json!({"data": {"pingInterval": 180000}})),
        Some(150)
    );
    assert_eq!(
        server_heartbeat_secs(&json!({"data": {"pingInterval": 60000}})),
        Some(60)
    );
    assert_eq!(
        server_heartbeat_secs(&json!({"data": {"keepAlive": 10}})),
        Some(30)
    );
    assert_eq!(server_heartbeat_secs(&json!({"data": {}})), None);
}

#[test]
fn wall_clock_sleep_jump_detector_catches_s3_suspend() {
    let t0 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    assert!(!wall_clock_jumped_from_sleep(
        t0,
        t0 + Duration::from_millis(600),
        Duration::from_millis(500),
    ));
    assert!(wall_clock_jumped_from_sleep(
        t0,
        t0 + Duration::from_secs(45),
        Duration::from_millis(500),
    ));
}

#[test]
fn delayed_original_message_does_not_overwrite_recalled_preview_and_preserves_sender_uid() {
    let (ctx, mut _rx, _dir) = ctx_with_events();
    let undo = json!({"data": {"groupMsgs": [{
        "uidFrom": "1000999888",
        "idTo": "511554024108118419",
        "msgKey": "group/511554024108118419",
        "msgType": "chat.undo",
        "content": {"globalMsgId": "m_early_undo", "cliMsgId": "c_early_undo"},
        "ts": "5000",
        "dName": "Minh",
    }]}});
    dispatch_chat(&ctx, "me1", &undo);
    ctx.db.update_conversation_last(ConversationLastUpdate {
        id: "511554024108118419",
        conv_type: "group",
        text: "Tin nhắn đã được thu hồi",
        msg_type: "chat.undo",
        ts: 5000,
        msg_id: "m_early_undo",
        cli_msg_id: "c_early_undo",
    });

    let delayed = json!({"data": {"groupMsgs": [{
        "uidFrom": "1000999888",
        "idTo": "511554024108118419",
        "msgKey": "group/511554024108118419",
        "msgType": "webchat",
        "content": "Nội dung nhạy cảm dài hơn ba mươi mốt byte đã bị thu hồi trước đó!",
        "ts": "5000",
        "msgId": "m_early_undo",
        "cliMsgId": "c_early_undo",
        "dName": "Minh",
    }]}});
    dispatch_chat(&ctx, "me1", &delayed);

    let conv = ctx
        .db
        .conversations()
        .into_iter()
        .find(|c| c.id == "511554024108118419")
        .expect("group conv");
    assert_eq!(conv.last_text, "Tin nhắn đã được thu hồi");
    assert_eq!(conv.last_msg_type, "chat.undo");

    let normal = json!({"data": {"groupMsgs": [{
        "uidFrom": "1000999888",
        "idTo": "511554024108118419",
        "msgKey": "group/511554024108118419",
        "msgType": "webchat",
        "content": "Chào nhóm",
        "ts": "6000",
        "msgId": "m_norm_1",
        "cliMsgId": "c_norm_1",
        "dName": "Minh",
    }]}});
    dispatch_chat(&ctx, "me1", &normal);
    let hist = ctx
        .db
        .history("511554024108118419", None, None, 10)
        .expect("history");
    let row = hist
        .iter()
        .find(|r| r.msg_id == "m_norm_1")
        .expect("m_norm_1 row");
    assert_eq!(row.sender, "Minh");
    assert_eq!(row.sender_uid, "1000999888");
}

#[test]
fn oa_msgs_and_zns_msgs_dispatch_and_mark_oa_conversation() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let v = json!({"data": {"znsMsgs": [{
        "oaId": "oa_longchau_1",
        "idTo": "me1",
        "msgType": "chat.webcontent",
        "content": r#"{"title":"Đặt lịch thành công","params":"{\"elements\":[{\"type\":\"table\",\"content\":[{\"key\":\"Mã\",\"value\":\"LP5370992\"}]}]}"}"#,
        "ts": "1796830440000",
        "msgId": "zns_m1",
        "dName": "Tiêm chủng Long Châu",
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("znsMsgs must emit MessageReceived") {
        DomainEvent::MessageReceived {
            thread_id, msg_id, ..
        } => {
            assert_eq!(thread_id, "oa_longchau_1");
            assert_eq!(msg_id, "zns_m1");
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let conv = ctx
        .db
        .conversations()
        .into_iter()
        .find(|c| c.id == "oa_longchau_1")
        .expect("OA conversation row");
    assert_eq!(conv.conv_type, "oa");
}

#[test]
fn realtime_oa_replay_respects_deleted_threads_cutoff_and_allows_newer() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    let oa_id = "oa_deleted_1";
    ctx.db
        .delete_thread_local_before(oa_id, 2_000_000)
        .expect("record deleted_threads cutoff");

    // Stale catchup/OA replay at or below cutoff must be dropped without recreating conversation.
    let stale_replay = json!({"data": {"pageMsgs": [{
        "uidFrom": oa_id,
        "idTo": "me1",
        "msgType": "chat.webcontent",
        "content": {"title": "Old promo", "description": "Old promo"},
        "ts": "2000000",
        "msgId": "oa_stale_1",
        "dName": "Promo OA",
    }]}});
    dispatch_chat(&ctx, "me1", &stale_replay);
    assert!(rx.try_recv().is_err(), "stale OA replay must not emit");
    assert!(
        ctx.db.conversations().into_iter().all(|c| c.id != oa_id),
        "stale OA replay must not recreate deleted thread"
    );

    // Newer OA message strictly after cutoff must be accepted normally.
    let newer = json!({"data": {"pageMsgs": [{
        "uidFrom": oa_id,
        "idTo": "me1",
        "msgType": "chat.webcontent",
        "content": {"title": "New alert", "description": "New alert"},
        "ts": "2000001",
        "msgId": "oa_new_2",
        "dName": "Promo OA",
    }]}});
    dispatch_chat(&ctx, "me1", &newer);
    match rx.try_recv().expect("newer OA message must emit") {
        DomainEvent::MessageReceived {
            thread_id, msg_id, ..
        } => {
            assert_eq!(thread_id, oa_id);
            assert_eq!(msg_id, "oa_new_2");
        }
        other => panic!("unexpected event: {other:?}"),
    }
    assert!(
        ctx.db.conversations().into_iter().any(|c| c.id == oa_id),
        "newer OA message must appear"
    );
}

#[test]
fn message_received_carries_hidden_and_muted_flags() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    ctx.db
        .remember_conversation("hidden_u", "Hidden", "", "user");
    ctx.db.sync_hidden_flags(&["hidden_u".to_string()]);
    ctx.db.sync_muted_flags(&["hidden_u".to_string()]);

    let v = json!({"data": {"msgs": [{
        "uidFrom": "hidden_u",
        "idTo": "0",
        "msgType": "webchat",
        "content": "ping",
        "ts": "1700000020000",
        "msgId": "hm1",
        "dName": "Hidden",
    }]}});
    dispatch_chat(&ctx, "me1", &v);

    match rx.try_recv().expect("MessageReceived") {
        DomainEvent::MessageReceived {
            thread_id,
            is_hidden,
            is_muted,
            ..
        } => {
            assert_eq!(thread_id, "hidden_u");
            assert!(is_hidden);
            assert!(is_muted);
        }
        other => panic!("unexpected event: {other:?}"),
    }
}

#[test]
fn group_setting_controls_and_events_emit_coalesced_group_info_invalidated() {
    let (ctx, mut rx, _dir) = ctx_with_events();

    // 1. Control frame with update_setting and add_admin for same group -> coalesced to 1 event.
    let v_ctrl = json!({"data": {"controls": [
        { "content": { "act_type": "update_setting", "data": r#"{"groupId":"g20001"}"# } },
        { "content": { "act": "add_admin", "data": { "grid": "20001" } } }
    ]}});
    dispatch_chat(&ctx, "me1", &v_ctrl);

    // 2. Group system message for a second group emits GroupInfoInvalidated.
    let v_msg = json!({"data": {"groupMsgs": [{
        "uidFrom": "admin1",
        "idTo": "20002",
        "msgKey": "group/20002",
        "msgType": "group.event",
        "content": {"action": "group.lock", "lockSendMsg": 1},
        "ts": "1700000030000",
        "msgId": "ge1",
        "dName": "Admin"
    }]}});
    dispatch_chat(&ctx, "me1", &v_msg);

    // 3. Plain-text message mentioning setting keywords must NOT emit GroupInfoInvalidated.
    let v_spoof = json!({"data": {"groupMsgs": [{
        "uidFrom": "peer1",
        "idTo": "20003",
        "msgKey": "group/20003",
        "msgType": "webchat",
        "content": r#"{"action":"group.setting","lockSendMsg":1}"#,
        "ts": "1700000031000",
        "msgId": "ge_spoof",
        "dName": "Peer"
    }]}});
    dispatch_chat(&ctx, "me1", &v_spoof);

    let mut invalidated = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let DomainEvent::GroupInfoInvalidated { group_id } = ev {
            invalidated.push(group_id);
        }
    }
    assert_eq!(invalidated, vec!["20001".to_string(), "20002".to_string()]);
}

#[test]
fn malformed_clear_unread_and_self_seen_missing_target_do_not_emit_bogus_clears() {
    let (ctx, mut rx, _dir) = ctx_with_events();
    ctx.db
        .remember_conversation("me1", "My Documents", "", "cloud");
    ctx.db.bump_unread("me1", 100);
    ctx.db.bump_unread("friend1", 100);

    let v = json!({
        "data": {
            "clearUnreadInfo": "{\"threadId\":\"friend1\"",
            "data": {
                "clearUnreadInfo": "[broken"
            },
            "controls": [
                {
                    "content": {
                        "act_type": "clear_unread_msg",
                        "data": "{malformed"
                    }
                }
            ],
            "seenMsgs": [
                { "uidFrom": "me1", "idTo": "0", "msgId": "101", "ts": "2000" }
            ]
        }
    });
    dispatch_chat(&ctx, "me1", &v);

    let mut cleared = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if let DomainEvent::UnreadCleared { thread_id } = ev {
            cleared.push(thread_id);
        }
    }
    assert!(
        cleared.is_empty(),
        "malformed clearUnreadInfo/controls or targetless self-seen must not emit UnreadCleared: {cleared:?}"
    );
}

#[test]
fn reconnect_collect_queues_appends_missing_offline_queues_once_with_cap() {
    let payload = json!({"data": {"qCmds": [{"cmd": 501, "subCmd": 0, "queueName": "live_1v1"}]}});
    let initial = collect_queues_for_open(&payload, false);
    assert_eq!(initial.queues.len(), 1);

    let reconnected = collect_queues_for_open(&payload, true);
    let pairs: Vec<(u16, u8)> = reconnected
        .queues
        .iter()
        .map(|(c, s, _)| (*c, *s))
        .collect();
    assert_eq!(pairs, vec![(501, 0), (510, 1), (511, 1)]);

    let already_has_510 = json!({"data": {"qCmds": [
        {"cmd": 510, "subCmd": 1, "queueName": "offline_1v1"},
        {"cmd": 521, "subCmd": 0, "queueName": "group_live"}
    ]}});
    let recon_dedup = collect_queues_for_open(&already_has_510, true);
    let pairs2: Vec<(u16, u8)> = recon_dedup
        .queues
        .iter()
        .map(|(c, s, _)| (*c, *s))
        .collect();
    assert_eq!(pairs2, vec![(510, 1), (521, 0), (511, 1)]);

    let full_items: Vec<Value> = (0..MAX_OPEN_QUEUES)
        .map(|i| json!({"cmd": 500 + (i as u64 % 90), "subCmd": (i as u64 / 90) + 10, "queueName": format!("q{i}")}))
        .collect();
    let full_payload = json!({"data": {"qCmds": full_items}});
    let capped = collect_queues_for_open(&full_payload, true);
    assert_eq!(capped.queues.len(), MAX_OPEN_QUEUES);
}

#[test]
fn dispatch_chat_classifies_offline_replays_vs_live_521_group_pushes() {
    assert!(is_replay_ws_frame(510, 1));
    assert!(is_replay_ws_frame(511, 1));
    assert!(is_replay_ws_frame(512, 0));
    assert!(is_replay_ws_frame(521, 1));
    assert!(!is_replay_ws_frame(521, 0));
    assert!(!is_replay_ws_frame(501, 0));

    let (ctx, mut rx, _dir) = ctx_with_events();
    let cases = [
        (510u64, 1u64, "msgs", "m_rep_510", true),
        (511u64, 1u64, "groupMsgs", "m_rep_511", true),
        (521u64, 1u64, "groupMsgs", "m_rep_521_1", true),
        (521u64, 0u64, "groupMsgs", "m_live_521_0", false),
        (501u64, 0u64, "msgs", "m_live_501_0", false),
    ];
    for (cmd, sub, bucket, mid, expect_replay) in cases {
        let msg = if bucket == "groupMsgs" {
            json!({
                "uidFrom": "peer_u",
                "idTo": "grp_1",
                "msgKey": "group/grp_1",
                "msgType": "webchat",
                "content": format!("msg {mid}"),
                "ts": "1700000100000",
                "msgId": mid,
                "dName": "Peer"
            })
        } else {
            json!({
                "uidFrom": "peer_u",
                "idTo": "me1",
                "msgType": "webchat",
                "content": format!("msg {mid}"),
                "ts": "1700000100000",
                "msgId": mid,
                "dName": "Peer"
            })
        };
        let frame = json!({
            "cmd": cmd,
            "subCmd": sub,
            "data": { bucket: [msg] }
        });
        dispatch_chat(&ctx, "me1", &frame);
        match rx.try_recv().expect("MessageReceived") {
            DomainEvent::MessageReceived {
                msg_id, is_replay, ..
            } => {
                assert_eq!(msg_id, mid);
                assert_eq!(
                    is_replay, expect_replay,
                    "cmd={cmd} sub={sub} expected is_replay={expect_replay}"
                );
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }
}
