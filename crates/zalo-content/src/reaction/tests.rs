use super::*;
use std::collections::HashMap;

fn reaction_map(entries: &[(&str, &[&str])]) -> Vec<Reaction> {
    let mut out = Vec::new();
    for (icon, uids) in entries {
        out.push(Reaction {
            icon: (*icon).to_string(),
            emoji: reaction_emoji(icon).to_string(),
            count: uids.len(),
            users: String::new(),
            uids: uids.iter().map(|u| (*u).to_string()).collect(),
        });
    }
    out
}

fn msg(id: &str, cli: &str, reactions: &[(&str, &[&str])]) -> Message {
    Message {
        id: id.to_string(),
        cli_id: cli.to_string(),
        reactions: reaction_map(reactions),
        ..Default::default()
    }
}

fn msg_names(
    id: &str,
    cli: &str,
    reactions: &[(&str, &[&str])],
    names: &[(&str, &str)],
) -> Message {
    let mut m = msg(id, cli, reactions);
    m.reaction_users = names
        .iter()
        .map(|(u, n)| ((*u).to_string(), (*n).to_string()))
        .collect::<HashMap<_, _>>();
    m
}

fn group<'a>(m: &'a Message, icon: &str) -> Option<&'a Reaction> {
    m.reactions.iter().find(|r| norm_icon(&r.icon) == icon)
}

#[test]
fn add_creates_new_reaction_group() {
    let mut list = vec![msg("42", "c42", &[])];
    assert!(apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "42",
        "/-heart",
        "u1",
        false,
        Lang::Vi
    ));
    let g = group(&list[0], "/-heart").expect("heart group");
    assert_eq!(g.uids, vec!["u1".to_string()]);
    assert_eq!(g.count, 1);
    assert_eq!(g.emoji, "❤️");
}

#[test]
fn add_matches_by_cli_id() {
    let mut list = vec![msg("srv-9", "cli-9", &[])];
    assert!(apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "cli-9",
        ":>",
        "u1",
        false,
        Lang::Vi
    ));
    assert!(group(&list[0], ":>").is_some());
}

#[test]
fn stacks_multiple_icons_and_taps_per_user() {
    let mut list = vec![msg("42", "c42", &[("/-strong", &["u1", "u2"])])];
    assert!(apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "42",
        "/-heart",
        "u1",
        false,
        Lang::Vi
    ));
    let strong = group(&list[0], "/-strong").expect("strong keeps u1, u2");
    assert_eq!(strong.uids, vec!["u1".to_string(), "u2".to_string()]);
    let heart = group(&list[0], "/-heart").unwrap();
    assert_eq!(heart.uids, vec!["u1".to_string()]);
    assert_eq!(reaction_total(&list[0]), 3);
}

#[test]
fn normalizes_spaced_reaction_code_on_merge() {
    let mut list = vec![msg("42", "c42", &[(" :-(( ", &["u1"])])];
    assert!(apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "42",
        ":-(( ",
        "u1",
        false,
        Lang::Vi
    ));
    assert_eq!(list[0].reactions.len(), 1);
    assert_eq!(group(&list[0], ":-((").unwrap().count, 2);
}

#[test]
fn removed_deletes_uid_from_group() {
    let mut list = vec![msg("42", "c42", &[("/-heart", &["u1", "u2"])])];
    assert!(apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "42",
        "/-heart",
        "u1",
        true,
        Lang::Vi
    ));
    let g = group(&list[0], "/-heart").unwrap();
    assert_eq!(g.uids, vec!["u2".to_string()]);
    assert_eq!(g.count, 1);
}

#[test]
fn empty_icon_removes_all_user_reactions() {
    let mut list = vec![msg("42", "c42", &[("/-heart", &["u1"]), (":>", &["u1"])])];
    assert!(apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "42",
        "",
        "u1",
        false,
        Lang::Vi
    ));
    assert!(list[0].reactions.is_empty());
}

#[test]
fn removed_clears_even_when_icon_is_present() {
    let mut list = vec![msg("42", "c42", &[(":o", &["u1"])])];
    assert!(apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "42",
        ":o",
        "u1",
        true,
        Lang::Vi
    ));
    assert!(list[0].reactions.is_empty());
}

#[test]
fn toggle_heart_reflects_state() {
    let mut list = vec![msg("42", "c42", &[])];
    assert!(!toggle_heart(&list, 0, "me"));
    apply_reaction_event_with_lang(&mut list, "t1", "42", HEART, "me", false, Lang::Vi);
    assert!(toggle_heart(&list, 0, "me"));
    apply_reaction_event_with_lang(&mut list, "t1", "42", HEART, "me", true, Lang::Vi);
    assert!(!toggle_heart(&list, 0, "me"));
}

#[test]
fn toggle_heart_ignores_other_icons() {
    let list = vec![msg("42", "c42", &[(":>", &["me"])])];
    assert!(!toggle_heart(&list, 0, "me"));
    assert_eq!(my_reaction(&list, 0, "me").as_deref(), Some(":>"));
}

#[test]
fn my_reaction_returns_none_for_invalid_inputs() {
    let list = vec![msg("42", "c42", &[("/-heart", &["u1"])])];
    assert_eq!(my_reaction(&list, 0, ""), None);
    assert_eq!(my_reaction(&list, 7, "u1"), None);
    assert_eq!(my_reaction(&list, 0, "u9"), None);
}

#[test]
fn inactive_thread_is_ignored() {
    let mut list = vec![msg("42", "c42", &[])];
    let before = list.clone();
    let ev = ReactionEvent {
        thread_id: "t2",
        msg_id: "42",
        icon: "/-heart",
        uid: "u1",
        removed: false,
    };
    assert!(!apply_reaction_active_with_lang(
        Some("t1"),
        &mut list,
        &ev,
        Lang::Vi
    ));
    assert!(!apply_reaction_active_with_lang(
        None,
        &mut list,
        &ev,
        Lang::Vi
    ));
    assert_eq!(list, before);
    assert!(apply_reaction_active_with_lang(
        Some("t2"),
        &mut list,
        &ev,
        Lang::Vi
    ));
    assert!(group(&list[0], "/-heart").is_some());
}

#[test]
fn missing_ids_are_noop() {
    let mut list = vec![msg("42", "c42", &[])];
    assert!(!apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "",
        "/-heart",
        "u1",
        false,
        Lang::Vi
    ));
    assert!(!apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "42",
        "/-heart",
        "",
        false,
        Lang::Vi
    ));
    assert!(!apply_reaction_event_with_lang(
        &mut list,
        "",
        "42",
        "/-heart",
        "u1",
        false,
        Lang::Vi
    ));
    assert!(list[0].reactions.is_empty());
}

#[test]
fn can_send_requires_both_msg_and_cli_id() {
    assert!(!can_send_reaction(&msg("", "", &[])));
    assert!(!can_send_reaction(&msg("42", "", &[])));
    assert!(!can_send_reaction(&msg("", "c42", &[])));
    assert!(can_send_reaction(&msg("42", "c42", &[])));
}

#[test]
fn repeated_taps_accumulate_count() {
    let mut list = vec![msg("42", "c42", &[("/-strong", &["u1", "u1"])])];
    apply_reaction_event_with_lang(&mut list, "t1", "42", "/-strong", "u1", false, Lang::Vi);
    let g = group(&list[0], "/-strong").unwrap();
    assert_eq!(g.uids.len(), 3);
    assert_eq!(g.count, 3);
}

#[test]
fn consecutive_hearts_increment_and_clear_on_remove() {
    let mut list = vec![msg("42", "c42", &[])];
    apply_reaction_event_with_lang(&mut list, "t1", "42", HEART, "u1", false, Lang::Vi);
    apply_reaction_event_with_lang(&mut list, "t1", "42", HEART, "u1", false, Lang::Vi);
    apply_reaction_event_with_lang(&mut list, "t1", "42", HEART, "u1", false, Lang::Vi);
    assert_eq!(group(&list[0], HEART).unwrap().count, 3);
    assert_eq!(reaction_total(&list[0]), 3);
    apply_reaction_event_with_lang(&mut list, "t1", "42", "", "u1", true, Lang::Vi);
    assert!(list[0].reactions.is_empty());
}

#[test]
fn unrelated_messages_stay_untouched() {
    let mut list = vec![
        msg("42", "c42", &[("/-heart", &["u1"])]),
        msg("43", "c43", &[("/-heart", &["u2"])]),
    ];
    let before_other = list[1].clone();
    assert!(apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "42",
        "",
        "u1",
        true,
        Lang::Vi
    ));
    assert_eq!(list[1], before_other);
    assert!(list[0].reactions.is_empty());
}

#[test]
fn rebuild_formats_users_counts_and_sorts() {
    let mut list = vec![msg_names(
        "42",
        "c42",
        &[("/-heart", &["u1", "u2"]), (":>", &["u3"])],
        &[("u1", "An"), ("u2", "Binh"), ("u3", "Chi")],
    )];
    apply_reaction_event_with_lang(&mut list, "t1", "42", "/-heart", "u3", false, Lang::Vi);
    let r = &list[0].reactions;
    assert_eq!(r.len(), 2);
    assert_eq!(r[0].icon, "/-heart");
    assert_eq!(r[0].count, 3);
    assert!(r[0].users.contains("An") && r[0].users.contains("Chi"));
    assert_eq!(r[1].icon, ":>");
    assert_eq!(r[1].count, 1);
}

#[test]
fn people_aggregates_by_uid_and_marks_self() {
    let m = msg_names(
        "42",
        "c42",
        &[("/-heart", &["me", "me", "u1"]), (":>", &["me"])],
        &[("u1", "Huỳnh"), ("me", "Tôi")],
    );
    let people = reaction_people_with_lang(&m, "me", "Bạn thân", false, Lang::Vi);
    assert_eq!(people.len(), 2);
    assert_eq!(people[0].uid, "me");
    assert_eq!(people[0].name, "Tôi (Bạn)");
    assert_eq!(people[0].total, 3);
    assert_eq!(
        people[0].codes,
        vec!["/-heart".to_string(), ":>".to_string()]
    );
    assert_eq!(people[1].name, "Huỳnh");
    assert_eq!(reaction_total(&m), 4);
    assert_eq!(reaction_preview(&m, 1), vec!["/-heart".to_string()]);
}

#[test]
fn people_fallback_names_match_thread_type() {
    let m = msg("42", "c42", &[("/-heart", &["u5"])]);
    let people = reaction_people_with_lang(&m, "me", "Lan", false, Lang::Vi);
    assert_eq!(people[0].name, "Lan");
    let people = reaction_people_with_lang(&m, "me", "Lan", true, Lang::Vi);
    assert_eq!(people[0].name, "u5");
    let m2 = msg("42", "c42", &[("/-heart", &["1234567890123"])]);
    let people = reaction_people_with_lang(&m2, "me", "", true, Lang::Vi);
    assert_eq!(people[0].name, "123456…");
    assert_eq!(short_uid("u5"), "u5");
    assert_eq!(short_uid(""), "?");
}

#[test]
fn self_uid_without_name_still_marks_self() {
    let m = msg("42", "c42", &[("/-heart", &["me"])]);
    let people = reaction_people_with_lang(&m, "me", "", true, Lang::Vi);
    assert_eq!(people[0].name, "me (Bạn)");
}

#[test]
fn localized_reaction_labels_support_vi_and_en() {
    let mut list_vi = vec![msg("42", "c42", &[])];
    assert!(apply_reaction_event_with_lang(
        &mut list_vi,
        "t1",
        "42",
        "/-heart",
        "unknown_u",
        false,
        Lang::Vi,
    ));
    assert_eq!(list_vi[0].reactions[0].users, "Ai đó");

    let mut list_en = vec![msg("42", "c42", &[])];
    assert!(apply_reaction_event_with_lang(
        &mut list_en,
        "t1",
        "42",
        "/-heart",
        "unknown_u",
        false,
        Lang::En,
    ));
    assert_eq!(list_en[0].reactions[0].users, "Someone");

    let m = msg_names("42", "c42", &[("/-heart", &["me"])], &[("me", "Alex")]);
    assert_eq!(
        reaction_people_with_lang(&m, "me", "", true, Lang::Vi)[0].name,
        "Alex (Bạn)"
    );
    assert_eq!(
        reaction_people_with_lang(&m, "me", "", true, Lang::En)[0].name,
        "Alex (You)"
    );
}

#[test]
fn djb2_hash_matches_js_utf16_vectors() {
    assert_eq!(djb2_like_i32_hash(""), 0);
    assert_eq!(djb2_like_i32_hash("🔥"), 1_772_680);
    assert_eq!(djb2_like_i32_hash("🎉"), 1_773_261);
    assert_eq!(djb2_like_i32_hash("👏"), 1_772_466);
    assert_eq!(djb2_like_i32_hash("🫡"), 1_773_155);
    assert_eq!(djb2_like_i32_hash("🫶"), 1_773_176);
    assert_eq!(djb2_like_i32_hash("❤️"), 377_643);
    assert_eq!(djb2_like_i32_hash("👨‍👩‍👧‍👦"), 718_074_637);
}

#[test]
fn official_reactions_cover_all_82_without_heart_fallback() {
    use std::collections::HashSet;
    assert_eq!(OFFICIAL_REACTIONS.len(), 82);
    let types: HashSet<i64> = OFFICIAL_REACTIONS.iter().map(|(t, _, _)| *t).collect();
    let icons: HashSet<&str> = OFFICIAL_REACTIONS.iter().map(|(_, c, _)| *c).collect();
    assert_eq!(types.len(), 82);
    assert_eq!(icons.len(), 82);

    for &(rt, code, uni) in OFFICIAL_REACTIONS {
        assert_eq!(official_reaction_icon(rt), Some(code));
        assert_eq!(official_reaction_code(code), Some((code, rt)));
        assert_eq!(canonical_reaction_icon(code), code);
        assert_eq!(reaction_emoji(code), uni);
        assert_ne!(reaction_emoji(code), "♥");
    }
}

#[test]
fn canonical_and_display_preserve_custom_unicode_emojis() {
    for emoji in ["🔥", "🫡", "🫶", "🫠", "👨‍👩‍👧‍👦"] {
        assert_eq!(canonical_reaction_icon(emoji), emoji);
        assert_eq!(reaction_emoji(emoji), emoji);
    }
    assert_eq!(canonical_reaction_icon("👍"), "/-strong");
    assert_eq!(canonical_reaction_icon("❤️"), "/-heart");
    assert_eq!(canonical_reaction_icon(":D"), ":d");
    assert_eq!(canonical_reaction_icon(" :-(( "), ":-((");
    assert_eq!(reaction_emoji(""), "");
}

#[test]
fn reaction_event_bounds_icon_length_groups_and_taps() {
    let mut list = vec![msg("42", "c42", &[])];
    let oversized = "x".repeat(MAX_REACTION_ICON_BYTES + 1);
    assert!(!apply_reaction_event_with_lang(
        &mut list,
        "t1",
        "42",
        &oversized,
        "u1",
        false,
        Lang::En
    ));
    assert!(list[0].reactions.is_empty());

    for i in 0..(MAX_REACTION_GROUPS_PER_MSG + 10) {
        let icon = format!(":r{i}:");
        apply_reaction_event_with_lang(&mut list, "t1", "42", &icon, "u1", false, Lang::En);
    }
    assert_eq!(list[0].reactions.len(), MAX_REACTION_GROUPS_PER_MSG);

    for _ in 0..(MAX_REACTION_TAPS_PER_USER_ICON + 25) {
        apply_reaction_event_with_lang(&mut list, "t1", "42", ":r0:", "u1", false, Lang::En);
    }
    assert_eq!(
        group(&list[0], ":r0:").unwrap().count,
        MAX_REACTION_TAPS_PER_USER_ICON
    );
}

#[test]
fn dm_self_reaction_without_user_map_does_not_attribute_peer_name() {
    let m = msg("77", "c77", &[("/-heart", &["me", "u_lan"])]);
    let people = reaction_people_with_lang(&m, "me", "Lan", false, Lang::Vi);
    assert_eq!(people.len(), 2);
    let me_entry = people.iter().find(|p| p.uid == "me").expect("me");
    let lan_entry = people.iter().find(|p| p.uid == "u_lan").expect("u_lan");
    assert_ne!(me_entry.name, "Lan (Bạn)");
    assert!(me_entry.name.contains("(Bạn)"));
    assert_eq!(lan_entry.name, "Lan");
}
