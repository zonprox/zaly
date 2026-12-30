//! Migrated messaging send, routing, decoding, reaction, and pin tests from `zalo-app/src/chat.rs`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use zalo_storage::CacheMessage;

use super::helpers::{
    content_hints_oa, content_value_text, decode_action_text, deleted_ids_from_content,
    embed_meta_in_content, embed_oa_extras_in_content, extract_mentions_from_msg, friend_is_oa,
    group_history_text, normalize_group_id,
};
use super::history::latest_msg_id;
use super::moderation::{delete_message, recall_message};
use super::pins::{PinRequest, msg_type_num, pin_message};
use super::reactions::{reaction_code, send_reaction, toggle_star};
use super::send::{build_send_payload, build_send_route, forward_message_raw};
use super::threads_enrich::missing_group_name_ids;
use super::threads_merge::{is_group_thread, is_member_count_preview};
use crate::context::EngineContext;
use crate::wire_mappers::num_or_str;

fn temp_ctx(tag: &str) -> (EngineContext, PathBuf) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "zalo-engine-msg-{tag}-{}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = EngineContext::new_headless(dir.clone()).expect("EngineContext::new_headless");
    (ctx, dir)
}

#[test]
fn send_payload_without_quote_matches_legacy_shape() {
    let p = build_send_payload("u1", "hi", 123, "imei1", None, None);
    assert_eq!(
        p,
        json!({
            "message": "hi",
            "clientId": 123,
            "imei": "imei1",
            "ttl": 0,
            "toid": "u1",
        })
    );
    assert!(p.get("quote").is_none());
    assert!(p.get("mentions").is_none());
}

#[test]
fn build_send_route_matches_pc_bundle_endpoints_and_payloads() {
    let (hk, _, path, p) = build_send_route(false, "111", "hello", 10, "im", None, None);
    assert_eq!(hk, &["chat", "chat4"]);
    assert_eq!(path, "/api/message/sms");
    assert_eq!(p["toid"], "111");

    let (hk, _, path, p) = build_send_route(true, "999", "hello group", 11, "im", None, None);
    assert_eq!(hk, &["group"]);
    assert_eq!(path, "/api/group/sendmsg");
    assert_eq!(p["grid"], "999");
    assert_eq!(p["visibility"], 0);

    let q = json!({
        "fromUid": "222",
        "msgId": "333",
        "cliMsgId": "444",
        "cliMsgType": "webchat",
        "ts": 555,
        "msg": "original"
    });
    let (_, _, path, p) = build_send_route(false, "111", "reply", 12, "im", Some(&q), None);
    assert_eq!(path, "/api/message/quote");
    assert_eq!(p["toid"], "111");
    assert_eq!(p["qmsgOwner"], 222);
    assert_eq!(p["qmsgId"], 333);
    assert_eq!(p["qmsgCliId"], 444);
    assert_eq!(p["qmsgType"], 1);
    assert_eq!(p["qmsg"], "original");

    let (_, _, path, p) = build_send_route(true, "999", "reply group", 13, "im", Some(&q), None);
    assert_eq!(path, "/api/group/quote");
    assert_eq!(p["grid"], "999");
    assert_eq!(p["qmsgId"], 333);

    let m = json!([{"uid": "222", "pos": 0, "len": 4, "type": 0}]);
    let (_, _, path, p) = build_send_route(true, "999", "@Alice hi", 14, "im", None, Some(&m));
    assert_eq!(path, "/api/group/mention");
    assert_eq!(p["grid"], "999");
    assert!(p["mentionInfo"].is_string());
}

#[test]
fn send_payload_carries_quote_and_mentions() {
    let quote = json!({"msgId": "m1", "text": "original"});
    let mentions = json!([{"uid": "u2", "pos": 0, "len": 3}]);
    let p = build_send_payload("u1", "hi @Bob", 7, "im", Some(&quote), Some(&mentions));
    assert_eq!(p["quote"], quote);
    assert_eq!(p["mentions"], mentions);
    assert_eq!(p["message"], "hi @Bob");
    assert_eq!(p["toid"], "u1");
}

#[test]
fn send_payload_ignores_null_quote() {
    let p = build_send_payload("u1", "hi", 1, "im", Some(&Value::Null), None);
    assert!(p.get("quote").is_none());
}

#[test]
fn group_detection_matches_desktop_shape() {
    assert!(is_group_thread("12345678901234567g"));
    assert!(is_group_thread("grp-123456789012345"));
    assert!(!is_group_thread("12345678901234567890"));
    assert!(!is_group_thread("12345"));
}

#[test]
fn normalize_group_id_strips_prefix_and_trims() {
    assert_eq!(
        normalize_group_id("2000000000000000001"),
        "2000000000000000001"
    );
    assert_eq!(
        normalize_group_id("group/2000000000000000001"),
        "2000000000000000001"
    );
    assert_eq!(normalize_group_id(" group/g123 "), "g123");
    assert_eq!(normalize_group_id("group/"), "");
    assert_eq!(normalize_group_id("  "), "");
    assert_eq!(normalize_group_id("oneone/me1"), "oneone/me1");
    assert_eq!(
        normalize_group_id("12345678901234567890"),
        "12345678901234567890"
    );
}

#[test]
fn missing_group_name_ids_detects_fallbacks_only() {
    let out = vec![
        json!({"id": "g1", "name": "Project Zaly", "group": true}),
        json!({"id": "2000000000000000001", "name": "Nhóm 2000000000000000001", "group": true}),
        json!({"id": "g123", "name": "g123", "group": true}),
        json!({"id": "g456", "name": "", "group": true}),
        json!({"id": "u9", "name": "u9", "group": false}),
        json!({"id": "2000000000000000001", "name": "Nhóm 2000000000000000001", "group": true}),
    ];
    assert_eq!(
        missing_group_name_ids(&out),
        vec![
            "2000000000000000001".to_string(),
            "g123".to_string(),
            "g456".to_string(),
        ]
    );
}

#[test]
fn member_count_preview_matches_getlg_shape() {
    assert!(is_member_count_preview("0 thành viên"));
    assert!(is_member_count_preview("12 thành viên"));
    assert!(!is_member_count_preview("12 thành viên nhắn tin"));
    assert!(!is_member_count_preview("thành viên"));
    assert!(!is_member_count_preview(""));
}

#[test]
fn typing_throttle_blocks_second_call_within_4s() {
    let (ctx, dir) = temp_ctx("typing");
    assert!(!ctx.typing_throttled("t1"), "first call must pass");
    assert!(
        ctx.typing_throttled("t1"),
        "second call within 4s must be blocked"
    );
    assert!(
        !ctx.typing_throttled("t2"),
        "other thread must not be blocked"
    );
    ctx.clear_typing("t1");
    assert!(
        !ctx.typing_throttled("t1"),
        "call after clear must pass again"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn latest_msg_id_reads_local_map() {
    let (ctx, dir) = temp_ctx("mid");
    assert!(latest_msg_id(&ctx, "u9").is_none());
    ctx.db.cache_message(&CacheMessage {
        thread_id: "u9",
        direction: "them",
        sender: "An",
        sender_uid: "",
        text: "hello",
        ts: 1_000,
        msg_id: Some("m9"),
        cli_msg_id: Some("c9"),
        msg_type: "chat.text",
        content: "",
    });
    assert_eq!(latest_msg_id(&ctx, "u9").as_deref(), Some("m9"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reaction_code_maps_ui_emoji() {
    use zalo_content::reaction::{OFFICIAL_REACTIONS, djb2_like_i32_hash, official_reaction_icon};

    assert_eq!(reaction_code("❤"), ("/-heart", 5));
    assert_eq!(reaction_code("👍"), ("/-strong", 3));
    assert_eq!(reaction_code("😂"), (":')", 7));
    assert_eq!(reaction_code("😮"), (":o", 32));
    assert_eq!(
        reaction_code("unknown"),
        ("unknown", djb2_like_i32_hash("unknown"))
    );
    assert_eq!(reaction_code(""), ("", 0));
    assert_eq!(reaction_code("/-beer"), ("/-beer", 99));
    assert_eq!(reaction_code("/-coffee"), ("/-coffee", 98));
    assert_eq!(reaction_code("/-cake"), ("/-bd", 126));
    assert_eq!(reaction_code("/-rose"), ("/-rose", 120));
    assert_eq!(reaction_code("/-ok"), ("/-ok", 68));
    assert_eq!(reaction_code(";xx"), (";xx", 29));
    assert_eq!(reaction_code(":*"), (":*", 14));
    assert_eq!(reaction_code(":-*"), (":-*", 8));
    assert_eq!(reaction_code(":d"), (":d", 6));
    assert_eq!(reaction_code(":D"), (":d", 6));
    assert_eq!(reaction_code(":p"), (":p", 18));
    assert_eq!(reaction_code(":P"), (":p", 18));
    assert_eq!(reaction_code(":$"), (":$", 19));
    assert_eq!(num_or_str("123"), json!(123));
    assert_eq!(num_or_str("m1"), json!("m1"));

    for &(rt, code, _) in OFFICIAL_REACTIONS {
        assert_eq!(reaction_code(code), (code, rt));
        assert_eq!(official_reaction_icon(rt), Some(code));
    }
}

#[test]
fn reaction_code_sad_variants_map_to_canonical() {
    assert_eq!(reaction_code("😢"), (":-((", 2));
    assert_eq!(reaction_code(":-("), (":-((", 2));
    assert_eq!(reaction_code(concat!(":-", "(", "(")), (":-((", 2));
    assert_eq!(reaction_code(":-(( "), (":-((", 2));
    assert_eq!(reaction_code(":-((("), (":-((", 2));
}

#[test]
fn reaction_code_maps_arbitrary_unicode_with_utf16_djb2_hash() {
    assert_eq!(reaction_code("🔥"), ("🔥", 1_772_680));
    assert_eq!(reaction_code("🎉"), ("🎉", 1_773_261));
    assert_eq!(reaction_code("👏"), ("👏", 1_772_466));
    assert_eq!(reaction_code("🫡"), ("🫡", 1_773_155));
    assert_eq!(reaction_code("🫶"), ("🫶", 1_773_176));
    assert_eq!(reaction_code("👨‍👩‍👧‍👦"), ("👨‍👩‍👧‍👦", 718_074_637));
}

#[test]
fn pin_topic_msg_type_is_numeric() {
    assert_eq!(msg_type_num(""), 1);
    assert_eq!(msg_type_num("text"), 1);
    assert_eq!(msg_type_num("webchat"), 1);
    assert_eq!(msg_type_num("2"), 2);
    assert_eq!(msg_type_num("chat.photo"), 32);
    assert_eq!(msg_type_num("chat.video.msg"), 44);
    assert_eq!(msg_type_num("share.file"), 46);
    assert_eq!(msg_type_num("unknown.custom"), 1);
}

#[test]
fn decode_action_text_pin_unpin_and_reminder() {
    let pin = json!({
        "action": "msginfo.actionlist",
        "description": "",
        "href": "",
        "params": json!({
            "msg": {
                "vi": "%1$s đã ghim tin nhắn %2$s.",
                "en": "%1$s pinned %2$s."
            },
            "highLightsV2": [
                {"uid": 636, "dpn": "Dô La"},
                {"uid": 777, "dpn": "gì thế ku?"}
            ]
        }).to_string()
    })
    .to_string();
    assert_eq!(
        decode_action_text("webchat", &pin, "[Tin nhắn]").as_deref(),
        Some("Dô La đã ghim tin nhắn gì thế ku.")
    );

    let unpin = json!({
        "action": "msginfo.actionlist",
        "params": {
            "msg": {"vi": "%1$s đã bỏ ghim tin nhắn %2$s."},
            "highLightsV2": [{"dpn": "An"}, {"dpn": "nhé"}]
        }
    })
    .to_string();
    assert_eq!(
        decode_action_text("chat.list.action", &unpin, "[Tin nhắn]").as_deref(),
        Some("An đã bỏ ghim tin nhắn nhé.")
    );

    let reminder = json!({
        "action": "msginfo.actionlist",
        "params": {
            "msg": {"vi": "%1$s tạo nhắc hẹn mới %2$s - %3$s."},
            "highLightsV2": [{"dpn": "An"}, {"dpn": "Họp"}, {"dpn": "9:00"}]
        }
    })
    .to_string();
    assert_eq!(
        decode_action_text("webchat", &reminder, "[Tin nhắn]").as_deref(),
        Some("An tạo nhắc hẹn mới Họp - 9:00.")
    );
}

#[test]
fn decode_action_text_missing_arg_leaves_no_placeholder() {
    let content = json!({
        "action": "msginfo.actionlist",
        "params": {
            "msg": {"vi": "%1$s đã ghim tin nhắn %2$s."},
            "highLightsV2": [{"dpn": "An"}]
        }
    })
    .to_string();
    let text = decode_action_text("webchat", &content, "[Tin nhắn]")
        .expect("should decode remaining placeholders");
    assert_eq!(text, "An đã ghim tin nhắn.");
    assert!(!text.contains('%'), "placeholder leaked: {text}");
}

#[test]
fn decode_action_text_keeps_highlight_indexes_and_skips_empty_entries() {
    let content = json!({
        "action": "msginfo.actionlist",
        "params": {
            "msg": {"vi": "%2$s"},
            "highLightsV2": [{}, {"dpn": "B"}]
        }
    })
    .to_string();
    assert_eq!(
        decode_action_text("webchat", &content, "[Tin nhắn]").as_deref(),
        Some("B")
    );

    let fallback = json!({
        "action": "msginfo.actionlist",
        "params": {
            "msg": {"vi": "%2$s"},
            "highLightsV2": [{}],
            "args": ["A", "B"]
        }
    })
    .to_string();
    assert_eq!(
        decode_action_text("webchat", &fallback, "[Tin nhắn]").as_deref(),
        Some("B")
    );
}

#[test]
fn decode_action_text_webcontent_zinstant_item() {
    let zinstant = json!({
        "params": {
            "item": {"zinstantdata_id": "1", "data_url": "https://x", "type": 1}
        }
    })
    .to_string();
    assert_eq!(
        decode_action_text("chat.webcontent", &zinstant, "[Tin nhắn]").as_deref(),
        Some("Thẻ Zalo")
    );
    assert_eq!(
        decode_action_text("chat.webcontent.v2", &zinstant, "[Tin nhắn]").as_deref(),
        Some("Thẻ Zalo")
    );

    let titled = json!({
        "description": "Birthday invitation card",
        "params": {"item": {"type": 1}}
    })
    .to_string();
    assert_eq!(
        decode_action_text("chat.webcontent", &titled, "[Tin nhắn]").as_deref(),
        Some("Birthday invitation card")
    );
}

#[test]
fn group_history_text_decodes_object_content_and_delete() {
    let pin = json!({
        "action": "msginfo.actionlist",
        "params": {
            "msg": {"vi": "%1$s đã ghim tin nhắn %2$s."},
            "highLightsV2": [{"dpn": "Dô La"}, {"dpn": "gì thế ku?"}]
        }
    });
    assert_eq!(
        group_history_text("webchat", &pin).as_deref(),
        Some("Dô La đã ghim tin nhắn gì thế ku.")
    );
    assert_eq!(
        group_history_text("chat.photo", &json!({"description": "nice photo"})).as_deref(),
        Some("nice photo")
    );
    assert_eq!(
        group_history_text("chat.photo", &json!({"href": "https://x"})).as_deref(),
        Some("[Ảnh]")
    );
    assert_eq!(group_history_text("chat.delete", &json!([])), None);
}

#[test]
fn decode_action_text_webcontent_and_garbage_fallback() {
    let web = json!({
        "params": json!({
            "customMsg": {"msg": {"vi": "Minh Anh đã đồng ý kết bạn"}}
        }).to_string()
    })
    .to_string();
    assert_eq!(
        decode_action_text("chat.webcontent", &web, "[Tin nhắn]").as_deref(),
        Some("Minh Anh đã đồng ý kết bạn")
    );

    assert_eq!(
        decode_action_text("webchat", "not valid json", "[Tin nhắn]").as_deref(),
        Some("[Tin nhắn]")
    );
    assert_eq!(
        decode_action_text("webchat", "", "original").as_deref(),
        Some("original")
    );
    let no_template = json!({"action": "msginfo.actionlist", "params": {}}).to_string();
    assert_eq!(
        decode_action_text("webchat", &no_template, "[Tin nhắn]"),
        None
    );
}

#[test]
fn deleted_ids_content_reads_both_global_and_client_id() {
    let content = r#"[{"actionType":0,"clientDelMsgId":987654321,"globalDelMsgId":8434473835257,"type":1,"uidFrom":1,"uidTo":2}]"#;
    let ids = deleted_ids_from_content(content);
    assert!(ids.contains(&"8434473835257".to_string()));
    assert!(ids.contains(&"987654321".to_string()));
    assert!(deleted_ids_from_content("garbage").is_empty());
}

#[tokio::test]
async fn a5_methods_require_login() {
    let (ctx, dir) = temp_ctx("login");
    let e = send_reaction(&ctx, "t", "1", "2", "❤").await.unwrap_err();
    assert!(e.contains("not logged in"), "unexpected: {e}");
    let e = recall_message(&ctx, "t", "1", "2").await.unwrap_err();
    assert!(e.contains("not logged in"), "unexpected: {e}");
    let e = delete_message(&ctx, "t", "1", "2", "", true)
        .await
        .unwrap_err();
    assert!(e.contains("not logged in"), "unexpected: {e}");
    let e = forward_message_raw(
        &ctx,
        "t",
        &json!({"text": "x"}),
        &["u2".to_string()],
        "",
        None,
    )
    .await
    .unwrap_err();
    assert!(e.contains("not logged in"), "unexpected: {e}");
    let e = pin_message(
        &ctx,
        PinRequest {
            thread_id: "t",
            msg_id: "1",
            cli_msg_id: "2",
            sender_uid: "",
            sender_name: "An",
            title: "hi",
            msg_type: "text",
            emoji: "",
            topic_type: 2,
            src: 1,
        },
    )
    .await
    .unwrap_err();
    assert!(e.contains("not logged in"), "unexpected: {e}");
    let e = toggle_star(&ctx, "t", 1, "x").unwrap_err();
    assert!(e.contains("not found"), "unexpected: {e}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn friend_and_content_oa_detection_avoids_false_positives() {
    assert!(friend_is_oa(&json!({"type": 3}), "An", 3));
    assert!(friend_is_oa(
        &json!({"type": 0, "isOfficial": true}),
        "An",
        0
    ));
    assert!(friend_is_oa(
        &json!({"type": 0, "oaInfo": {"id": 1}}),
        "An",
        0
    ));
    assert!(!friend_is_oa(&json!({"type": 0}), "OA Shopee", 0));
    assert!(!friend_is_oa(
        &json!({"type": 0}),
        "Tài khoản chính thức ABC",
        0
    ));
    assert!(!friend_is_oa(&json!({"type": 0}), "Bảo Oanh", 0));
    assert!(!friend_is_oa(
        &json!({"type": 0, "isOfficial": false}),
        "An",
        0
    ));
    assert!(!friend_is_oa(&json!({"type": 0, "oaInfo": {}}), "An", 0));
    assert!(!friend_is_oa(&json!({}), "", 0));

    assert!(content_hints_oa(
        "chat.webcontent",
        r#"{"oaId":"123","href":"x"}"#
    ));
    assert!(content_hints_oa(
        "chat.webcontent.v2",
        "https://oa.zalo.me/abc"
    ));
    assert!(!content_hints_oa(
        "webchat",
        r#"{"zinstantData":{"bizId":"9"}}"#
    ));
    assert!(!content_hints_oa("webchat", "tải loadAll nhé"));
    assert!(!content_hints_oa("chat.photo", r#"{"oaId":1}"#));
}

#[test]
fn embed_meta_in_content_preserves_mentions_and_extract_mentions_handles_shapes() {
    let m1 = json!({
        "content": "Hi @An",
        "mentions": [{"uid": "u2", "pos": 3, "len": 3, "type": 0}]
    });
    let extracted = extract_mentions_from_msg(&m1).expect("mentions array");
    let embedded = embed_meta_in_content(
        m1.get("content"),
        m1.get("quote"),
        m1.get("propertyExt"),
        Some(&extracted),
    );
    let parsed: Value = serde_json::from_str(&embedded).unwrap();
    assert_eq!(parsed["text"], "Hi @An");
    assert_eq!(parsed["mentions"][0]["uid"], "u2");
    assert_eq!(parsed["mentions"][0]["pos"], 3);
    assert_eq!(parsed["mentions"][0]["len"], 3);

    let m2 = json!({
        "content": "@All meeting",
        "propertyExt": {"ext": r#"{"mentions":[{"uid":"-1","pos":0,"len":4,"type":1}]}"#}
    });
    let extracted2 = extract_mentions_from_msg(&m2).expect("mentions in propertyExt.ext");
    assert_eq!(extracted2[0]["uid"], "-1");

    let m3 = json!({
        "content": "Hi @Bob",
        "params": r#"{"mentions":[{"uid":"u9","pos":3,"len":4,"type":0}]}"#
    });
    let extracted3 = extract_mentions_from_msg(&m3).expect("mentions in params");
    assert_eq!(extracted3[0]["uid"], "u9");
}

#[test]
fn embed_meta_and_oa_extras_preserve_array_broadcast_with_property_ext() {
    let oa_arr = json!([
        {
            "title": "+20% Promo",
            "description": "Bonus 20% top-up",
            "thumb": "https://cdn.zadn.vn/vt.jpg",
            "href": "https://oa.zalo.me/vt"
        },
        {
            "title": "Top up now",
            "description": "null",
            "thumb": "https://cdn.zadn.vn/topup.png",
            "href": "https://oa.zalo.me/topup"
        }
    ]);
    let prop = json!({ "type": 0, "subType": 0 });
    let out_arr = embed_meta_in_content(Some(&oa_arr), None, Some(&prop), None);
    let parsed: Value = serde_json::from_str(&out_arr).expect("valid json");
    assert_eq!(parsed["title"], "+20% Promo");
    assert_eq!(parsed["thumb"], "https://cdn.zadn.vn/vt.jpg");
    assert_eq!(parsed["attaches"].as_array().unwrap().len(), 2);

    let arr_str = Value::String(oa_arr.to_string());
    let out_str = embed_meta_in_content(Some(&arr_str), None, Some(&prop), None);
    let parsed2: Value = serde_json::from_str(&out_str).expect("valid json");
    assert_eq!(parsed2["attaches"].as_array().unwrap().len(), 2);
    assert_eq!(
        content_value_text(Some(&oa_arr), "chat.list.action"),
        "Bonus 20% top-up"
    );

    let msg_top = json!({
        "content": "+20% Promo",
        "attaches": oa_arr
    });
    let merged = embed_oa_extras_in_content("+20% Promo".into(), &msg_top);
    let p3: Value = serde_json::from_str(&merged).expect("valid json");
    assert_eq!(p3["thumb"], "https://cdn.zadn.vn/vt.jpg");
    assert_eq!(p3["attaches"].as_array().unwrap().len(), 2);
}

#[test]
fn plain_text_json_messages_do_not_forge_cards_or_metadata() {
    let forged = r#"{"quote":{"msg":"spoof"},"mentions":[{"uid":"evil","pos":0,"len":1}],"title":"Fake Card"}"#;
    let text_val = Value::String(forged.to_string());
    assert_eq!(content_value_text(Some(&text_val), "webchat"), forged);

    let auth_mentions = json!([{"uid": "real", "pos": 0, "len": 4}]);
    let embedded = super::helpers::embed_meta_in_content_typed(
        "webchat",
        Some(&text_val),
        None,
        None,
        Some(&auth_mentions),
    );
    let parsed: Value = serde_json::from_str(&embedded).expect("json");
    assert_eq!(parsed["text"], forged);
    assert!(parsed.get("quote").is_none());
    assert_eq!(parsed["mentions"][0]["uid"], "real");

    let msg = zalo_domain::model::message::Message {
        kind: "webchat".into(),
        raw: r#"{"poll_id":99,"question":"Spoof","options":[{"option_id":1,"content":"Yes","votes":1}]}"#.into(),
        ..Default::default()
    };
    assert!(super::parse_poll_from_message(&msg).is_none());

    let (_, _, info) = super::send_forward::build_forward_payload(
        "share.file",
        &json!({ "title": "secret.pdf", "href": "file:///etc/passwd" }),
    );
    assert_eq!(info["url"], "");
}

#[test]
fn alias_list_parser_supports_v1_v2_json_data_and_rejects_errors() {
    let v1 = json!({
        "error_code": 0,
        "data": {
            "items": [
                { "userId": "1001", "alias": "Boss Minh" },
                { "friendId": 1002, "alias": "  Dev An  " },
                { "userId": "1003", "alias": "   " }
            ],
            "updateTime": "1700000000"
        }
    });
    let parsed = super::moderation::parse_alias_list_response(&v1).expect("parse v1");
    assert_eq!(
        parsed,
        vec![
            ("1001".to_string(), "Boss Minh".to_string()),
            ("1002".to_string(), "Dev An".to_string()),
        ]
    );

    let root_items = json!({
        "items": [{ "uid": "2001", "alias": "Client A" }]
    });
    assert_eq!(
        super::moderation::parse_alias_list_response(&root_items).expect("parse root items"),
        vec![("2001".to_string(), "Client A".to_string())]
    );

    let encoded_data = json!({
        "error_code": 0,
        "data": r#"{"items":[{"userId":"3001","alias":"Partner B"}]}"#
    });
    assert_eq!(
        super::moderation::parse_alias_list_response(&encoded_data).expect("parse string data"),
        vec![("3001".to_string(), "Partner B".to_string())]
    );

    let inner_err = json!({ "error_code": 114, "error_message": "invalid param", "data": null });
    assert!(super::moderation::parse_alias_list_response(&inner_err).is_err());

    let missing_items = json!({ "error_code": 0, "data": {} });
    assert!(super::moderation::parse_alias_list_response(&missing_items).is_err());

    let explicit_empty = json!({ "error_code": 0, "data": { "items": [] } });
    assert!(
        super::moderation::parse_alias_list_response(&explicit_empty)
            .expect("explicit empty")
            .is_empty()
    );
}

#[test]
fn user_aliases_override_names_in_threads_messages_and_revert_when_cleared() {
    let dir = std::env::temp_dir().join(format!("zaly-alias-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = crate::context::EngineContext::new_headless(dir.clone()).expect("ctx");
    ctx.db
        .switch_account_with_master_key(&dir, "me_uid", &[0x44u8; 32])
        .expect("switch");
    ctx.ctx.lock().unwrap().uid = Some("me_uid".into());
    let guard = ctx.session_guard();

    ctx.db.remember_user("u_42", "Original Zalo Name");
    ctx.db
        .remember_conversation("u_42", "Original Zalo Name", "", "user");

    // Apply alias: takes precedence across DB helpers, user_names overlay, and messages/quotes.
    ctx.apply_single_alias(&guard, "u_42", "Team Lead");
    assert_eq!(
        ctx.resolve_display_name("u_42", "Original Zalo Name"),
        "Team Lead"
    );
    assert_eq!(
        super::threads::thread_name_from_db(&ctx, "u_42").as_deref(),
        Some("Team Lead")
    );
    assert_eq!(
        ctx.user_names_with_aliases()
            .get("u_42")
            .map(String::as_str),
        Some("Team Lead")
    );

    let mut msgs = vec![zalo_domain::model::message::Message {
        id: "m1".into(),
        mine: false,
        sender: "Original Zalo Name".into(),
        sender_uid: "u_42".into(),
        quote: Some(zalo_domain::model::message::QuoteMeta {
            owner: "Original Zalo Name".into(),
            owner_id: "u_42".into(),
            msg: "hello".into(),
            ..Default::default()
        }),
        ..Default::default()
    }];
    super::history::apply_aliases_to_messages(&ctx, &mut msgs);
    assert_eq!(msgs[0].sender, "Team Lead");
    assert_eq!(msgs[0].quote.as_ref().unwrap().owner, "Team Lead");

    // Removing alias restores the original Zalo name from conversations / user_names.
    ctx.apply_single_alias(&guard, "u_42", "");
    assert_eq!(
        ctx.resolve_display_name("u_42", "Original Zalo Name"),
        "Original Zalo Name"
    );
    assert_eq!(
        super::threads::thread_name_from_db(&ctx, "u_42").as_deref(),
        Some("Original Zalo Name")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn search_messages_filtered_and_list_thread_senders_delegate_to_storage() {
    let dir = std::env::temp_dir().join(format!("zaly-search-del-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let engine = crate::ZaloEngine::new_headless(dir.clone()).expect("engine");
    let ctx = engine.context();
    ctx.db
        .switch_account_with_master_key(&dir, "me_uid", &[0x52u8; 32])
        .expect("switch");
    ctx.db.remember_user("u_alice", "Alice");
    ctx.db.cache_message(&zalo_storage::CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "Alice",
        sender_uid: "u_alice",
        text: "Earlier text before photo",
        ts: 1_700_000_001_000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        content: "",
    });
    ctx.db.cache_message(&zalo_storage::CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "Alice",
        sender_uid: "u_alice",
        text: "[Photo]",
        ts: 1_700_000_002_000,
        msg_id: Some("m2"),
        cli_msg_id: Some("c2"),
        msg_type: "chat.photo",
        content: r#"{"href":"https://f.zdn.vn/p.jpg","thumb":"https://f.zdn.vn/t.jpg"}"#,
    });

    let filter = zalo_domain::model::message::ChatSearchFilter {
        kind: zalo_domain::model::message::SearchMediaKindFilter::Photo,
        sender_uid: Some("u_alice".into()),
        time: zalo_domain::model::message::SearchTimeFilter::Any,
    };
    let hits = engine
        .messaging()
        .search_messages_filtered("t1", "", &filter, 20)
        .await
        .expect("filtered search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].msg_id, "m2");
    assert_eq!(hits[0].thumb_url, "https://f.zdn.vn/t.jpg");
    assert_eq!(hits[0].preceding_text, "Earlier text before photo");

    let senders = engine.messaging().list_thread_senders("t1").await;
    assert_eq!(senders, vec![("u_alice".to_string(), "Alice".to_string())]);

    let _ = std::fs::remove_dir_all(&dir);
}
