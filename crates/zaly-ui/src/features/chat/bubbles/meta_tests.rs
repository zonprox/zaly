//! Unit tests for message metadata extraction (`sticker_url_hint`, `poll_of`, `quote_of`).

use zalo_domain::i18n::Lang;
use zalo_domain::model as domain;

use super::meta::{poll_of, quote_of, sticker_url_hint};

#[test]
fn quote_of_prefers_preparsed_quote_meta_without_reparsing_raw_json() {
    let m = domain::Message {
        raw: "not-even-valid-json{{{".into(),
        quote: Some(domain::QuoteMeta {
            owner: "Minh".into(),
            owner_id: "100001".into(),
            msg: "".into(),
            msg_id: "m99".into(),
            cli_id: "c99".into(),
            ts: 1_700_000_000_000,
            thumb: "https://example.com/t.jpg".into(),
            media_type: "photo".into(),
        }),
        ..Default::default()
    };
    let q = quote_of(&m, Lang::En).expect("pre-parsed quote used");
    assert_eq!(q.owner, "Minh");
    assert_eq!(q.owner_id, "100001");
    assert_eq!(q.msg_id, "m99");
    assert!(!q.msg.is_empty());
}

#[test]
fn sticker_url_hint_rejects_non_https_userinfo_and_untrusted_hosts() {
    let mk = |kind: &str, url: &str| domain::Attachment {
        kind: kind.into(),
        url: url.into(),
        ..Default::default()
    };

    assert_eq!(
        sticker_url_hint(&mk("sticker", "https://zalo-api.zadn.vn/sticker/123.png")).as_deref(),
        Some("https://zalo-api.zadn.vn/sticker/123.png")
    );
    assert_eq!(
        sticker_url_hint(&mk("image", "https://stc.zaloapp.com/emoticon/smile.webp")).as_deref(),
        Some("https://stc.zaloapp.com/emoticon/smile.webp")
    );

    // Reject HTTP, UNC, local paths, zasset, userinfo spoofing, and path-only domain substrings.
    assert!(sticker_url_hint(&mk("sticker", "http://stc.zadn.vn/sticker/1.png")).is_none());
    assert!(
        sticker_url_hint(&mk("sticker", "zasset://localhost/thumb/../../etc/passwd")).is_none()
    );
    assert!(sticker_url_hint(&mk("image", r"\\attacker.example\zadn.vn\sticker.png")).is_none());
    assert!(
        sticker_url_hint(&mk("image", "https://attacker.example/zadn.vn/sticker.png")).is_none()
    );
    assert!(
        sticker_url_hint(&mk(
            "sticker",
            "https://stc.zadn.vn@attacker.example/sticker.png"
        ))
        .is_none()
    );
    assert!(sticker_url_hint(&mk("sticker", "https:///zadn.vn/sticker.png")).is_none());
}

#[test]
fn poll_of_rejects_plain_webchat_json_and_accepts_poll_kind() {
    let raw = r#"{"poll_id":42,"question":"Lunch?","options":[{"option_id":1,"content":"Pho"}]}"#;
    let spoof = domain::Message {
        kind: "webchat".into(),
        raw: raw.into(),
        ..Default::default()
    };
    assert!(poll_of(&spoof).is_none());

    let real = domain::Message {
        kind: "group.poll".into(),
        raw: raw.into(),
        ..Default::default()
    };
    let parsed = poll_of(&real).expect("group.poll parses");
    assert_eq!(parsed.poll_id, 42);
    assert_eq!(parsed.question, "Lunch?");
    assert_eq!(parsed.options.len(), 1);
}

#[test]
fn alias_preferred_over_raw_sender_quote_owner_and_mention_label() {
    use super::meta::prefer_alias_for_uid;
    use super::quote::resolve_quote_owner_prefer_alias;
    use super::text::resolve_mention_display_label;
    use std::collections::HashMap;

    let mut aliases = HashMap::new();
    aliases.insert("u100".to_string(), "Anh Minh (Công ty)".to_string());

    assert_eq!(
        prefer_alias_for_uid("u100", &aliases).as_deref(),
        Some("Anh Minh (Công ty)")
    );
    assert_eq!(prefer_alias_for_uid("u999", &aliases), None);

    assert_eq!(
        resolve_quote_owner_prefer_alias("Minh Nguyen", "u100", "me_1", "Me", &aliases).as_deref(),
        Some("Anh Minh (Công ty)")
    );
    assert_eq!(
        resolve_quote_owner_prefer_alias("", "u999", "me_1", "Me", &aliases),
        None
    );

    assert_eq!(
        resolve_mention_display_label("@Minh Nguyen", "u100", false, &aliases),
        "@Anh Minh (Công ty)"
    );
    assert_eq!(
        resolve_mention_display_label("@Lan", "u999", false, &aliases),
        "@Lan"
    );
}

#[test]
fn group_sender_alias_is_not_overwritten_by_one_to_one_thread_name() {
    use super::meta::resolve_group_sender_from_sources;
    use std::collections::HashMap;
    use zalo_domain::model as domain;

    let mut aliases = HashMap::new();
    aliases.insert("u100".to_string(), "Sếp Minh".to_string());
    let thread = domain::Thread {
        id: "u100".to_string(),
        name: "Minh Nguyen (Thread)".to_string(),
        avatar: "https://s120-ava-talk.zadn.vn/t.jpg".to_string(),
        ..Default::default()
    };
    let friend = domain::FriendItem {
        uid: "u100".to_string(),
        name: "Minh Friend".to_string(),
        ..Default::default()
    };

    let (name, avatar, auth) = resolve_group_sender_from_sources(
        "u100",
        "Minh Raw",
        &aliases,
        Some(&thread),
        Some(&friend),
    );
    assert_eq!(name, "Sếp Minh");
    assert_eq!(avatar, "https://s120-ava-talk.zadn.vn/t.jpg");
    assert!(auth);

    // Without alias, falls back to 1-1 thread name over friend/raw.
    let (no_alias_name, _, auth2) = resolve_group_sender_from_sources(
        "u100",
        "Minh Raw",
        &HashMap::new(),
        Some(&thread),
        Some(&friend),
    );
    assert_eq!(no_alias_name, "Minh Nguyen (Thread)");
    assert!(auth2);
}
