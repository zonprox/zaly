//! Migrated message row/preview/receipt/cache unit tests from `apps/zaly-desktop/src/api.rs`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use zalo_content::reaction::reaction_emoji;
use zalo_domain::events::DomainEvent;
use zalo_domain::model::conversation::Thread;
use zalo_domain::model::group::GroupMember;
use zalo_domain::model::media::MediaArchive;
use zalo_domain::model::message::{
    MentionSpan, Message, MsgStatusEntry, ReceiptOverall, RichBlock, RichInline, RichMessage,
};

use super::cache::{MessagingCaches, THREAD_MSG_CACHE_MAX_LEN};
use super::receipts::classify_msg_receipts;
use crate::context::EngineContext;
use crate::social::presence::{LAST_ONLINE_CACHE_CAP, record_friend_presence_capped};
use crate::wire_mappers::message::{
    message_from_event, message_from_row, parse_hidden_msg_item, preview_text,
};
use crate::wire_mappers::message_content::compact_raw_for_ram;
use crate::wire_mappers::thread::{sort_threads, thread_from_value};

#[test]
fn sort_threads_preserves_pin_order_and_latest_message() {
    let mut list = vec![
        Thread {
            id: "u_old".into(),
            name: "Old".into(),
            last_ts: 1000,
            ..Default::default()
        },
        Thread {
            id: "u_pin2".into(),
            name: "Pin 2".into(),
            pinned: true,
            pin_order: Some(1),
            last_ts: 9000,
            ..Default::default()
        },
        Thread {
            id: "u_new".into(),
            name: "Newest".into(),
            last_ts: 5000,
            ..Default::default()
        },
        Thread {
            id: "u_pin1".into(),
            name: "Pin 1".into(),
            pinned: true,
            pin_order: Some(0),
            last_ts: 0,
            ..Default::default()
        },
    ];
    sort_threads(&mut list);
    let ids: Vec<&str> = list.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["u_pin1", "u_pin2", "u_new", "u_old"]);
}

#[test]
fn parse_photo_message_and_reactions() {
    let row = json!({
        "from": "them",
        "text": "[Hình ảnh]",
        "sender": "An",
        "ts": 1700000000,
        "msg_type": "chat.photo",
        "content": r#"{"thumb":"https://s120-ava-talk.zadn.vn/a.jpg","href":"https://s120-ava-talk.zadn.vn/b.jpg"}"#,
        "msgId": "111",
        "cliMsgId": "222",
        "starred": true,
        "reactions": {"/-strong": ["u1", "u2"], "/-heart": ["u3"]},
        "reaction_users": {"u1": "An", "u2": "Binh", "u3": "Chi"},
    });
    let m = message_from_row(&row);
    assert_eq!(m.kind, "chat.photo");
    assert!(!m.mine);
    assert!(m.starred);
    let a = m.attachment.expect("photo attachment expected");
    assert_eq!(a.kind, "image");
    assert_eq!(a.url, "https://s120-ava-talk.zadn.vn/a.jpg");
    assert_eq!(m.reactions.len(), 2);
    assert_eq!(m.reactions[0].count, 2);
    assert_eq!(m.reactions[0].emoji, "👍");
    assert_eq!(m.reactions[0].users, "An, Binh");
}

#[test]
fn parse_sticker_message() {
    let row = json!({
        "from": "me", "text": "[Sticker]", "sender": "", "ts": 1,
        "msg_type": "chat.sticker",
        "content": r#"{"id":12345,"catId":678,"type":7}"#,
        "msgId": "", "cliMsgId": "1",
    });
    let m = message_from_row(&row);
    assert_eq!(m.sticker, Some((12345, 678)));
    assert_eq!(m.id, "1");
}

#[test]
fn webcontent_oa_produces_rich_model() {
    let content = json!({
        "params": json!({
            "customMsg": {"msg": {"vi": "Cảm ơn %1$s đã quan tâm"}},
            "highLightsV2": [{"dpn": "An"}]
        })
        .to_string()
    })
    .to_string();
    let row = json!({
        "from": "them", "text": "[Tin nhắn]", "sender": "OA", "ts": 5,
        "msg_type": "chat.webcontent", "content": content,
        "msgId": "9", "cliMsgId": "9",
    });
    let m = message_from_row(&row);
    let rich = m.rich.expect("webcontent OA must have rich model");
    let RichBlock::Paragraph(p) = &rich.blocks[0] else {
        panic!("unexpected block: {:?}", rich.blocks);
    };
    assert_eq!(p.plain(), "Cảm ơn An đã quan tâm");

    let plain = json!({
        "from": "me", "text": "hello", "sender": "", "ts": 6,
        "msg_type": "webchat", "content": "hello", "msgId": "10", "cliMsgId": "10",
    });
    assert!(message_from_row(&plain).rich.is_none());
}

#[test]
fn webcontent_whitespace_and_zinstant_keep_rich_model() {
    let content = "  ".to_string()
        + &json!({"description": "Team meeting invite", "params": "{\"item\":\"{\\\"data_url\\\":\\\"https://h.zdn.vn/x\\\"}\"}"})
            .to_string();
    let row = json!({
        "from": "them", "text": "[Tin nhắn]", "sender": "OA", "ts": 7,
        "msg_type": "chat.webcontent.v2", "content": content,
        "msgId": "11", "cliMsgId": "11",
    });
    let m = message_from_row(&row);
    let rich = m.rich.expect("leading whitespace must not drop rich");
    assert_eq!(rich.subtitle, "Team meeting invite");
    assert_eq!(rich.data_url, "https://h.zdn.vn/x");
    assert!(rich.renderable());
}

#[test]
fn thread_parse_member_count_and_group_flags() {
    let v = json!({
        "id": "2000000000000000001", "name": "Project Zaly", "last": "meeting 9am",
        "group": true, "member": 7, "unread": 2, "lastTs": 1,
        "pinned": false, "muted": false, "hidden": false,
    });
    let t = thread_from_value(&v, &[], &[]);
    assert!(t.group);
    assert_eq!(t.member, 7);
    assert_eq!(t.name, "Project Zaly");
    assert!(!t.oa && !t.cloud && !t.derived);

    let t = thread_from_value(&v, &["g2000000000000000001".to_string()], &[]);
    assert!(t.pinned);

    let t = thread_from_value(&json!({"id": "u1", "name": "An", "group": false}), &[], &[]);
    assert_eq!(t.member, 0);
    assert!(!t.group);
}

#[test]
fn gif_preview_uses_gif_file_instead_of_p_thumb() {
    let row = json!({
        "from": "them", "text": "[GIF]", "sender": "An", "ts": 1,
        "msg_type": "chat.gif",
        "content": r#"{"thumb":"https://s120-ava-talk.zadn.vn/g.p","href":"https://s120-ava-talk.zadn.vn/g.gif"}"#,
        "msgId": "1", "cliMsgId": "2",
    });
    let m = message_from_row(&row);
    let a = m.attachment.expect("attachment required");
    assert_eq!(a.kind, "gif");
    assert_eq!(a.url, "https://s120-ava-talk.zadn.vn/g.gif");
    assert_eq!(a.thumb, a.url);

    let photo = json!({
        "from": "them", "text": "[Ảnh]", "sender": "", "ts": 1,
        "msg_type": "chat.photo",
        "content": r#"{"thumb":"https://s120-ava-talk.zadn.vn/a.jpg","href":"https://s120-ava-talk.zadn.vn/b.jpg"}"#,
        "msgId": "3", "cliMsgId": "4",
    });
    let m = message_from_row(&photo);
    let a = m.attachment.expect("attachment required");
    assert_eq!(a.kind, "image");
    assert_eq!(a.thumb, "https://s120-ava-talk.zadn.vn/a.jpg");
}

#[test]
fn preview_by_message_kind() {
    let mut m = Message {
        kind: "chat.photo".into(),
        text: "caption".into(),
        ..Default::default()
    };
    assert_eq!(preview_text(&m), "caption");
    m.text.clear();
    assert_eq!(preview_text(&m), "[Ảnh]");
    m.text = "caption".into();
    m.kind = "chat.sticker".into();
    assert_eq!(preview_text(&m), "[Sticker]");
    m.kind = "webchat".into();
    assert_eq!(preview_text(&m), "caption");
}

#[test]
fn preview_rich_oa_uses_title_when_text_empty() {
    let mut m = Message {
        kind: "chat.webcontent".into(),
        text: String::new(),
        rich: Some(RichMessage {
            title: "Weekend offer".into(),
            subtitle: "From OA Shop".into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(preview_text(&m), "Weekend offer");
    m.rich.as_mut().unwrap().title.clear();
    assert_eq!(preview_text(&m), "From OA Shop");

    let mut m2 = Message {
        kind: "chat.webcontent.v2".into(),
        text: String::new(),
        rich: Some(RichMessage {
            blocks: vec![RichBlock::Paragraph(RichInline::from_text(
                "Reply to claim gift",
            ))],
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(preview_text(&m2), "Reply to claim gift");
    m2.rich = Some(RichMessage::default());
    assert_eq!(preview_text(&m2), "[Tin nhắn]");
    m2.text = "already has text".into();
    assert_eq!(preview_text(&m2), "already has text");
}

#[test]
fn map_reaction_emoji() {
    assert_eq!(reaction_emoji("/-strong"), "👍");
    assert_eq!(reaction_emoji(":>"), "😆");
    assert_eq!(reaction_emoji("/-heart"), "❤️");
}

#[test]
fn classify_msg_receipts_separates_seen_and_delivered_by_global_id() {
    let m = Message {
        id: "1000".into(),
        cli_id: "c1".into(),
        mine: true,
        text: "Alo".into(),
        ts: 1700000000000,
        ..Default::default()
    };
    let entries = vec![
        MsgStatusEntry {
            uid: "u1".into(),
            name: "Lan".into(),
            avatar: String::new(),
            seen_msg_id: 1005,
            deliver_msg_id: 1005,
            updated_ts: 1,
        },
        MsgStatusEntry {
            uid: "u2".into(),
            name: "Minh".into(),
            avatar: String::new(),
            seen_msg_id: 990,
            deliver_msg_id: 1002,
            updated_ts: 1,
        },
        MsgStatusEntry {
            uid: "u3".into(),
            name: "Nam".into(),
            avatar: String::new(),
            seen_msg_id: 500,
            deliver_msg_id: 800,
            updated_ts: 1,
        },
    ];
    let members = vec![
        GroupMember {
            uid: "u1".into(),
            name: "Lan".into(),
            ..Default::default()
        },
        GroupMember {
            uid: "u2".into(),
            name: "Minh".into(),
            ..Default::default()
        },
        GroupMember {
            uid: "u3".into(),
            name: "Nam".into(),
            ..Default::default()
        },
        GroupMember {
            uid: "me".into(),
            name: "Me".into(),
            ..Default::default()
        },
    ];
    let rep = classify_msg_receipts(&m, &entries, "me", "", "", true, &members);
    assert_eq!(rep.overall, ReceiptOverall::Seen);
    assert_eq!(rep.overall.label(zalo_domain::i18n::Lang::Vi), "Đã xem");
    assert_eq!(rep.overall.label(zalo_domain::i18n::Lang::En), "Seen");
    assert_eq!(rep.seen.len(), 1);
    assert_eq!(rep.seen[0].uid, "u1");
    assert_eq!(rep.delivered.len(), 1);
    assert_eq!(rep.delivered[0].uid, "u2");
    assert_eq!(rep.unseen.len(), 1);
    assert_eq!(rep.unseen[0].uid, "u3");
}

#[test]
fn message_from_row_and_preview_handle_all_14_synced_types() {
    let row = |kind: &str, text: &str, content: &str| {
        message_from_row(&json!({
            "id": 1,
            "direction": "them",
            "sender": "An",
            "text": text,
            "ts": 1_700_000_000_000_i64,
            "msg_type": kind,
            "content": content,
        }))
    };

    let m = row("webchat", "Hello", "");
    assert_eq!(preview_text(&m), "Hello");

    let m = row(
        "chat.photo",
        "[Ảnh]",
        r#"{"href":"https://p/1.jpg","thumb":"https://p/t.jpg"}"#,
    );
    assert_eq!(m.attachment.as_ref().unwrap().kind, "image");
    assert_eq!(preview_text(&m), "[Ảnh]");

    let m = row("chat.sticker", "", r#"{"catId":12045,"id":47629}"#);
    assert!(m.sticker.is_some());
    assert_eq!(preview_text(&m), "[Sticker]");

    let m_link = row(
        "chat.recommended",
        "[Liên kết]",
        r#"{"action":"recommened.link","href":"https://example.com","title":"Article"}"#,
    );
    assert_eq!(m_link.attachment.as_ref().unwrap().kind, "link");
    assert_eq!(preview_text(&m_link), "[Liên kết]");

    let m_card = row(
        "chat.recommended",
        "[Danh thiếp]",
        r#"{"action":"recommened.user","title":"Minh","params":"123"}"#,
    );
    assert_eq!(m_card.attachment.as_ref().unwrap().kind, "contact");

    let m_call = row(
        "chat.recommended",
        "0:43",
        r#"{"action":"recommened.calltime","title":"sendBubbleMessage","params":"{\"calltype\":0,\"duration\":43}"}"#,
    );
    assert!(m_call.rich.is_none());
    assert_eq!(m_call.attachment.as_ref().unwrap().kind, "call");
    assert_eq!(preview_text(&m_call), "Cuộc gọi thoại");

    let m_miss = row(
        "chat.recommended",
        "Cuộc gọi nhỡ",
        r#"{"action":"recommened.misscall","title":"sendBubbleMessage","params":"{\"calltype\":1,\"duration\":0}"}"#,
    );
    assert!(m_miss.rich.is_none());
    assert_eq!(m_miss.attachment.as_ref().unwrap().kind, "call");

    let m_gcall = row(
        "chat.recommended",
        "[Cuộc gọi]",
        r#"{"action":"recommened.groupcall","title":"sendGroupCallMessage","description":"Group video call","params":"{\"callId\":1448727589,\"type\":1,\"duration\":45}"}"#,
    );
    assert!(m_gcall.rich.is_none());
    assert_eq!(m_gcall.attachment.as_ref().unwrap().kind, "call");
    assert!(
        m_gcall
            .attachment
            .as_ref()
            .unwrap()
            .detail
            .contains("groupcall")
    );

    let m_live_bubble = row(
        "chat.recommended",
        "Call",
        r#"{"title":"sendBubbleMessage","description":"Call","params":"{\"calltype\":0,\"duration\":12}"}"#,
    );
    assert!(m_live_bubble.rich.is_none());
    assert_eq!(m_live_bubble.attachment.as_ref().unwrap().kind, "call");

    let m = row(
        "chat.list.action",
        "Zalo login succeeded",
        r#"{"action":"action.open.logindevices"}"#,
    );
    assert_eq!(m.text, "Zalo login succeeded");

    let m = row(
        "chat.undo",
        "Tin nhắn đã được thu hồi",
        r#"{"recalled":true}"#,
    );
    assert_eq!(preview_text(&m), "Tin nhắn đã được thu hồi");

    let m = row(
        "share.file",
        "report.zip",
        r#"{"title":"report.zip","href":"https://f/r.zip"}"#,
    );
    assert_eq!(m.attachment.as_ref().unwrap().kind, "file");

    let m = row(
        "group.poll",
        "Poll: Lunch",
        r#"{"action":"create","params":"{\"pollId\":\"1\"}"}"#,
    );
    assert_eq!(m.kind, "group.poll");

    let m = row(
        "chat.webcontent",
        "Reminder: Sync",
        r#"{"params":"{\"item\":{\"title\":\"Sync\"}}"}"#,
    );
    assert_eq!(m.kind, "chat.webcontent");

    let m = row(
        "chat.video.msg",
        "[Video]",
        r#"{"href":"https://v/a.mp4","thumb":"https://v/t.jpg"}"#,
    );
    assert_eq!(m.attachment.as_ref().unwrap().kind, "video");
    assert_eq!(preview_text(&m), "[Video]");

    let m = row(
        "chat.location.new",
        "[Vị trí]",
        r#"{"params":"{\"latitude\":10.78,\"longitude\":106.75}","description":"95 Ta Hien"}"#,
    );
    assert_eq!(m.attachment.as_ref().unwrap().kind, "location");
    assert_eq!(preview_text(&m), "[Vị trí]");

    let m = row(
        "chat.gif",
        "[GIF]",
        r#"{"href":"https://g/a.gif","thumb":"https://g/a.gif"}"#,
    );
    assert_eq!(m.attachment.as_ref().unwrap().kind, "gif");
    assert_eq!(preview_text(&m), "[GIF]");

    let m = row(
        "chat.voice",
        "[Tin nhắn thoại]",
        r#"{"params":"{\"m4a\":\"https://v/a.aac\",\"duration\":4096}"}"#,
    );
    assert_eq!(m.attachment.as_ref().unwrap().kind, "voice");
    assert_eq!(preview_text(&m), "[Tin nhắn thoại]");

    let m = row(
        "chat.doodle",
        "[Hình vẽ]",
        r#"{"href":"https://d/1.jpg","thumb":"https://d/1.jpg"}"#,
    );
    assert_eq!(m.attachment.as_ref().unwrap().kind, "image");
    assert_eq!(m.attachment.as_ref().unwrap().title, "");
    assert_eq!(m.attachment.as_ref().unwrap().detail, "");
}

#[test]
fn message_from_row_parses_mentions_from_content_and_property_ext() {
    let m1 = message_from_row(&json!({
        "msg_type": "webchat",
        "text": "Hi @Nguyen Van A and @All",
        "content": r#"{"mentions":[{"uid":-1,"pos":21,"len":4},{"uid":"100234","pos":3,"len":13},{"uid":"bad","pos":0,"len":0}]}"#,
        "ts": 1_700_000_000_000_i64,
    }));
    assert_eq!(
        m1.mentions,
        vec![
            MentionSpan {
                uid: "100234".into(),
                pos: 3,
                len: 13
            },
            MentionSpan {
                uid: "-1".into(),
                pos: 21,
                len: 4
            },
        ]
    );

    let m2 = message_from_row(&json!({
        "msg_type": "webchat",
        "text": "@Binh check this",
        "content": r#"{"propertyExt":{"mentions":"[{\"uid\":555,\"pos\":0,\"len\":5}]"}}"#,
        "ts": 1_700_000_000_001_i64,
    }));
    assert_eq!(
        m2.mentions,
        vec![MentionSpan {
            uid: "555".into(),
            pos: 0,
            len: 5
        }]
    );

    let m3 = message_from_event(&DomainEvent::MessageReceived {
        thread_id: "t1".into(),
        from_me: false,
        sender: "An".into(),
        sender_uid: "u9".into(),
        text: "Ping @An".into(),
        ts: 1_700_000_000_002_i64,
        msg_type: "webchat".into(),
        content_raw: r#"{"mentions":[{"uid":"u9","pos":5,"len":3}]}"#.into(),
        msg_id: "m3".into(),
        cli_msg_id: "c3".into(),
        is_group: false,
        is_hidden: false,
        is_muted: false,
        is_replay: false,
    })
    .expect("message from event");
    assert_eq!(
        m3.mentions,
        vec![MentionSpan {
            uid: "u9".into(),
            pos: 5,
            len: 3
        }]
    );

    let m4 = message_from_row(&json!({
        "msg_type": "chat.undo",
        "text": "Tin nhắn đã được thu hồi",
        "content": r#"{"mentions":[{"uid":"1","pos":0,"len":3}]}"#,
        "ts": 1_700_000_000_003_i64,
    }));
    assert!(m4.mentions.is_empty());
}

#[test]
fn update_thread_msg_cache_caps_at_45_tail_messages() {
    let caches = MessagingCaches::new();
    let tid = "test-thread-cap-45";
    let msgs: Vec<Message> = (0..100)
        .map(|i| Message {
            id: format!("m{i}"),
            ts: 1000 + i as i64,
            text: format!("msg {i}"),
            ..Default::default()
        })
        .collect();
    caches.update_thread_msg_cache(tid, &msgs);
    let cached = caches.get_thread_msg_cache(tid).expect("thread cached");
    assert_eq!(cached.len(), THREAD_MSG_CACHE_MAX_LEN);
    assert_eq!(cached.first().unwrap().id, "m55");
    assert_eq!(cached.last().unwrap().id, "m99");
}

#[test]
fn compact_raw_for_ram_drops_giant_rich_html_and_preserves_ui_metadata() {
    let giant_oa = format!(r#"{{"zinstantData":"{}"}}"#, "x".repeat(4096));
    assert!(compact_raw_for_ram(giant_oa.clone(), true).is_empty());
    assert_eq!(compact_raw_for_ram(giant_oa.clone(), false), giant_oa);

    let giant_with_quote = format!(r#"{{"quote":{{}},"body":"{}"}}"#, "y".repeat(4096));
    assert_eq!(
        compact_raw_for_ram(giant_with_quote.clone(), true),
        giant_with_quote
    );

    let small = r#"{"title":"short"}"#.to_string();
    assert_eq!(compact_raw_for_ram(small.clone(), true), small);
}

#[test]
fn update_thread_msg_cache_evicts_empty_and_invalidate_all_clears_msg_caches() {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "zalo-engine-cache-inval-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = EngineContext::new_headless(dir.clone()).expect("EngineContext");

    ctx.msg_caches.update_thread_msg_cache("t_empty", &[]);
    assert!(ctx.msg_caches.get_thread_msg_cache("t_empty").is_none());

    ctx.msg_caches
        .update_thread_msg_cache("t1", &[Message::default()]);
    assert!(ctx.msg_caches.get_thread_msg_cache("t1").is_some());
    ctx.msg_caches.update_thread_msg_cache("t1", &[]);
    assert!(ctx.msg_caches.get_thread_msg_cache("t1").is_none());

    ctx.msg_caches
        .update_thread_msg_cache("t2", &[Message::default()]);
    ctx.msg_caches
        .put_older_page_cache("t2", 100, vec![Message::default()]);
    ctx.msg_caches
        .put_media_cache("t2", MediaArchive::default());
    ctx.presence_caches.seed_user_mini("u_keep", "", "Keep", "");

    ctx.msg_caches.invalidate_all_msg_caches();

    assert!(ctx.msg_caches.thread_msg_cache.lock().unwrap().is_empty());
    assert!(ctx.msg_caches.older_page_cache.lock().unwrap().is_empty());
    assert!(ctx.msg_caches.thread_media_cache.lock().unwrap().is_empty());
    assert!(ctx.presence_caches.cached_user_mini("u_keep").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn message_from_row_handles_bankcard_contact_caption_and_compacted_rtf() {
    let bank_row = json!({
        "msg_type": "chat.webcontent",
        "text": "[Tài khoản ngân hàng]",
        "content": json!({
            "action": "zinstant.bankcard",
            "params": json!({
                "bubbleItem": {"data_url": "https://zinst-stc.zadn.vn/static/3m/11845/abc"},
                "customMsg": {"msg": "VCB 0123456789"}
            }).to_string()
        }).to_string(),
    });
    let m_bank = message_from_row(&bank_row);
    let att_b = m_bank.attachment.expect("bank attachment");
    assert_eq!(att_b.kind, "bank");
    assert_eq!(att_b.url, "https://zinst-stc.zadn.vn/static/3m/11845/abc");
    assert_eq!(att_b.detail, "VCB 0123456789");
    assert!(m_bank.rich.is_none());

    let contact_row = json!({
        "msg_type": "chat.recommended",
        "text": "[Danh thiếp]",
        "content": json!({
            "action": "recommened.user",
            "title": "Nguyen Van A",
            "thumb": "https://s120-ava-talk.zadn.vn/a.jpg",
            "description": json!({
                "phone": "0901234567",
                "qrCodeUrl": "https://qr-talk.zdn.vn/1/qr.jpg",
                "gUid": "987654321",
                "caption": "Contact number for A"
            }).to_string()
        }).to_string(),
    });
    let m_c = message_from_row(&contact_row);
    let att_c = m_c.attachment.expect("contact attachment");
    assert_eq!(att_c.kind, "contact");
    assert_eq!(att_c.detail, "0901234567");
    assert_eq!(att_c.url, "https://qr-talk.zdn.vn/1/qr.jpg");
    assert_eq!(att_c.href, "987654321");
    assert_eq!(m_c.text, "Contact number for A");

    let raw_json_desc = r#"{"phone":"0902881869","qrCodeUrl":"https:\/\/qr-talk.zdn.vn\/24\/3866654\/9cb2ebf4eeb807e65ea9.jpg"}"#;
    let contact_raw_text = json!({
        "msg_type": "chat.recommended",
        "text": raw_json_desc,
        "content": json!({
            "action": "recommened.user",
            "title": "Lan Phuong",
            "thumb": "https://s120-ava-talk.zadn.vn/lp.jpg",
            "description": raw_json_desc,
            "params": "3866654"
        }).to_string(),
    });
    let m_lp = message_from_row(&contact_raw_text);
    assert_eq!(m_lp.text, "");
    let att_lp = m_lp.attachment.as_ref().expect("contact attachment");
    assert_eq!(att_lp.kind, "contact");
    assert_eq!(att_lp.detail, "0902881869");
    assert_eq!(preview_text(&m_lp), "[Danh thiếp] Lan Phuong");

    let rtf_row = json!({
        "msg_type": "webchat",
        "text": "Urgent notice",
        "content": r#"{"action":"rtf","params":"{\"styles\":[{\"start\":0,\"len\":6,\"st\":\"b,c_db342e\"}],\"ver\":0}","remains":[]}"#,
    });
    let m_r = message_from_row(&rtf_row);
    let doc = m_r.rtf.expect("compacted rtf parsed via text fallback");
    assert_eq!(doc.lines[0].runs[0].text, "Urgent");
    assert!(doc.lines[0].runs[0].bold);
    assert_eq!(doc.lines[0].runs[0].color.as_deref(), Some("#db342e"));
}

#[test]
fn message_from_row_preparses_quote_meta_and_clears_on_undo() {
    let row = json!({
        "msgId": "888",
        "cliMsgId": "777",
        "from": "them",
        "sender": "Binh",
        "senderUid": "2002",
        "text": "Sounds good",
        "ts": 1_700_000_100_000_i64,
        "msg_type": "webchat",
        "content": json!({
            "text": "Sounds good",
            "quote": {
                "owner": "An",
                "ownerId": "1001",
                "msg": "",
                "globalMsgId": "555",
                "cliMsgId": "444",
                "cliMsgType": 32,
                "ts": 1_700_000_050_000_i64,
                "attach": "{\"thumb\":\"https://cdn.zadn.vn/qthumb.jpg\"}"
            }
        }).to_string(),
    });
    let m = message_from_row(&row);
    let q = m.quote.expect("pre-parsed QuoteMeta");
    assert_eq!(q.owner, "An");
    assert_eq!(q.owner_id, "1001");
    assert_eq!(q.msg, "[Hình ảnh]");
    assert_eq!(q.msg_id, "555");
    assert_eq!(q.cli_id, "444");
    assert_eq!(q.ts, 1_700_000_050_000_i64);
    assert_eq!(q.thumb, "https://cdn.zadn.vn/qthumb.jpg");
    assert_eq!(q.media_type, "32");

    let recalled = message_from_row(&json!({
        "msgId": "888",
        "msg_type": "chat.undo",
        "text": "Tin nhắn đã được thu hồi",
        "content": row["content"].clone(),
    }));
    assert!(recalled.quote.is_none());
}

#[test]
fn parse_hidden_msg_item_preserves_thread_name_and_presence_cache_is_bounded() {
    let item = parse_hidden_msg_item(&json!({
        "thread_id": "g_team_01",
        "thread_name": "Engineering Group",
        "msg_id": "m10",
        "cli_msg_id": "c10",
        "sender": "Minh",
        "text": "Hidden text",
        "ts": 1_700_000_000_000_i64,
        "hidden": true,
        "trashed": false,
        "msg_type": "webchat",
        "content": "{}"
    }))
    .expect("hidden msg item");
    assert_eq!(item.thread_id, "g_team_01");
    assert_eq!(item.thread_name, "Engineering Group");
    assert!(item.hidden);

    let mut map = HashMap::new();
    for i in 0..(LAST_ONLINE_CACHE_CAP + 200) {
        record_friend_presence_capped(
            &mut map,
            &format!("u_{i}"),
            Some("online".into()),
            1_700_000_000_000 + i as i64,
        );
        assert!(map.len() <= LAST_ONLINE_CACHE_CAP);
    }
    assert!(map.contains_key(&format!("u_{}", LAST_ONLINE_CACHE_CAP + 199)));
}

#[test]
fn parse_image_gif_video_preserves_original_href_for_lightbox() {
    // Image: `url` is thumbnail, `href` keeps original so lightbox opens full resolution.
    let m = message_from_row(&json!({
        "msg_type": "chat.photo",
        "content": r#"{"thumb":"https://z/t.jxl","href":"https://z/full.jxl"}"#,
    }));
    let a = m.attachment.clone().unwrap();
    assert_eq!(a.kind, "image");
    assert_eq!(a.url, "https://z/t.jxl");
    assert_eq!(a.href, "https://z/full.jxl");

    // Video: href is the actual mp4 file (poster is in thumb).
    let m = message_from_row(&json!({
        "msg_type": "chat.video.msg",
        "content": r#"{"thumb":"https://z/poster.jxl","href":"https://z/v.mp4"}"#,
    }));
    let a = m.attachment.unwrap();
    assert_eq!(a.kind, "video");
    assert_eq!(a.href, "https://z/v.mp4");

    // mp4-backed GIF: url = still thumb, href = mp4.
    let m = message_from_row(&json!({
        "msg_type": "chat.gif",
        "content": r#"{"thumb":"https://z/g.jxl","href":"https://z/g.mp4"}"#,
    }));
    let a = m.attachment.unwrap();
    assert_eq!(a.kind, "gif");
    assert_eq!(a.url, "https://z/g.jxl");
    assert_eq!(a.href, "https://z/g.mp4");

    // .gif file GIF: url uses the gif file itself instead of the `.p` thumb.
    let m = message_from_row(&json!({
        "msg_type": "chat.gif",
        "content": r#"{"thumb":"https://z/g.p","href":"https://z/g.gif"}"#,
    }));
    let a = m.attachment.unwrap();
    assert_eq!(a.kind, "gif");
    assert_eq!(a.url, "https://z/g.gif");
    assert_eq!(a.href, "https://z/g.gif");
}

#[test]
fn photo_attachment_prefers_params_hd_over_compressed_href() {
    let m = message_from_row(&json!({
        "msg_type": "chat.photo",
        "text": "[Ảnh]",
        "content": json!({
            "href": "https://f20-zpc.zdn.vn/1/normal.jpg",
            "thumb": "https://t-f20-zpc.zdn.vn/1/thumb.jpg",
            "params": "{\"hd\":\"https://b-f11-zpc.zdn.vn/1/hd.jpg\",\"width\":1915,\"height\":592}"
        }).to_string()
    }));
    let att = m.attachment.expect("attachment");
    assert_eq!(att.href, "https://b-f11-zpc.zdn.vn/1/hd.jpg");
    assert_eq!(att.thumb, "https://t-f20-zpc.zdn.vn/1/thumb.jpg");
}
