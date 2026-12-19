//! Migrated unit tests for polls, reminders, and group member lookup (`apps/zaly-desktop/src/api.rs`).

use serde_json::json;
use zalo_domain::model::group::{GroupMember, GroupMemberIndex};

use super::reminders::parse_reminders_response;
use crate::wire_mappers::poll::parse_poll_value;

#[test]
fn parse_reminder_supports_object_and_array_shapes() {
    let arr = json!({
        "data": [
            {"reminderId": "r1", "emoji": "⏰", "startTime": 10, "params": "{\"title\":\"meeting\"}"}
        ]
    });
    let parsed = parse_reminders_response(&arr);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].id, "r1");
    assert_eq!(parsed[0].title, "meeting");
    assert_eq!(parsed[0].ts, 10);

    let obj = json!({
        "data": {
            "items": [
                {"topicId": "t2", "title": "Standup", "createTime": 25}
            ]
        }
    });
    let parsed_obj = parse_reminders_response(&obj);
    assert_eq!(parsed_obj.len(), 1);
    assert_eq!(parsed_obj[0].id, "t2");
    assert_eq!(parsed_obj[0].title, "Standup");
}

#[test]
fn parse_poll_value_reads_options_and_votes() {
    let v = json!({
        "poll_detail": {
            "poll_id": 778899,
            "question": "Where should we have lunch?",
            "allow_multi_choices": true,
            "allow_add_new_option": true,
            "options": [
                { "option_id": 1, "content": "Pho", "votes": 3, "voted": true },
                { "option_id": 2, "content": "Bun cha", "votes": 2, "voted": false }
            ]
        }
    });
    let p = parse_poll_value(&v).expect("poll");
    assert_eq!(p.poll_id, 778899);
    assert_eq!(p.question, "Where should we have lunch?");
    assert!(p.allow_multi);
    assert!(p.allow_add);
    assert_eq!(p.options.len(), 2);
    assert_eq!(p.total_votes, 5);
    assert!(p.options[0].voted);
    assert_eq!(p.options[1].content, "Bun cha");
}

#[test]
fn group_member_index_resolves_uid_and_never_collides_duplicate_display_names() {
    let members = vec![
        GroupMember {
            uid: "1001".into(),
            global: "G_MINH_1".into(),
            name: "Minh".into(),
            avatar: "https://ava/minh1.jpg".into(),
            admin: true,
        },
        GroupMember {
            uid: "1002".into(),
            global: "G_MINH_2".into(),
            name: "Minh".into(),
            avatar: "https://ava/minh2.jpg".into(),
            admin: false,
        },
        GroupMember {
            uid: "1003".into(),
            global: "G_LAN".into(),
            name: "Lan".into(),
            avatar: "https://ava/lan.jpg".into(),
            admin: false,
        },
    ];

    let idx = GroupMemberIndex::from_members(&members);

    // 1) Same name "Minh" with different sender_uid/globalId resolves distinctly without colliding.
    assert_eq!(
        idx.resolve("1001", "Minh").map(|m| m.uid.as_str()),
        Some("1001")
    );
    assert_eq!(
        idx.resolve("1002", "Minh").map(|m| m.uid.as_str()),
        Some("1002")
    );
    assert_eq!(
        idx.resolve("G_MINH_2", "Minh").map(|m| m.uid.as_str()),
        Some("1002")
    );

    // 2) Non-empty sender_uid missing from list returns None instead of falling back to a namesake.
    assert!(idx.resolve("9999", "Lan").is_none());
    assert!(idx.resolve("9999", "Minh").is_none());

    // 3) Legacy history messages missing sender_uid (""): fall back by name only when unique.
    assert!(
        idx.resolve("", "Minh").is_none(),
        "two members named Minh must not guess when sender_uid is missing"
    );
    assert_eq!(idx.resolve("", "Lan").map(|m| m.uid.as_str()), Some("1003"));
}

#[test]
fn poll_vote_sums_use_saturating_arithmetic_without_overflow() {
    let v = json!({
        "poll_detail": {
            "poll_id": 100,
            "question": "Overflow test",
            "options": [
                { "option_id": 1, "content": "A", "votes": i64::MAX, "voted": false },
                { "option_id": 2, "content": "B", "votes": 10, "voted": false }
            ]
        }
    });
    let mut poll = parse_poll_value(&v).expect("poll");
    assert_eq!(poll.total_votes, i64::MAX);
    super::polls::apply_vote(&mut poll, &[1]);
    assert_eq!(poll.options[0].votes, i64::MAX);
    assert_eq!(poll.total_votes, i64::MAX);
}

#[test]
fn parse_visible_remote_todo_items_filters_hidden_and_locked_threads() {
    let dir = std::env::temp_dir().join(format!("zaly-todo-filter-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = crate::context::EngineContext::new_headless(dir.clone()).expect("ctx");
    ctx.db
        .switch_account_with_master_key(&dir, "u_todo", &[0x11u8; 32])
        .expect("switch");
    ctx.db.remember_conversation("t_vis", "Visible", "", "user");
    ctx.db.remember_conversation("t_hid", "Hidden", "", "user");
    ctx.db
        .set_conversation_flags("t_hid", Some(true), None, None, None);

    let arr = vec![
        json!({ "id": "1", "content": "Public task", "extra": "{\"toUid\":\"t_vis\"}" }),
        json!({ "id": "2", "content": "Secret task", "extra": "{\"toUid\":\"t_hid\"}" }),
        json!({ "id": "3", "content": "Unlinked task" }),
    ];
    let items = super::todos::parse_visible_remote_todo_items(&ctx, &arr);
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["1", "3"]);
    let _ = std::fs::remove_dir_all(&dir);
}
