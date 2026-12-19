use super::{
    ChatListEntry, msg_boundary_key, resolve_prepended_anchor_index,
    resolve_scroll_anchor_from_entries,
};
use crate::features::chat::rows::Row;
use gpui::{ListOffset, px};
use zalo_domain::model as domain;

#[test]
fn scroll_anchor_from_visible_range_skips_dividers_and_preserves_top_offset() {
    let m0 = domain::Message {
        id: "m_01".into(),
        cli_id: "c_01".into(),
        ts: 1_000,
        ..Default::default()
    };
    let m1 = domain::Message {
        id: "m_02".into(),
        cli_id: "c_02".into(),
        ts: 2_000,
        ..Default::default()
    };
    let messages = vec![m0, m1];
    let entries = vec![
        ChatListEntry::TopPad,
        ChatListEntry::Row(Row::Day { ts: 1_000 }),
        ChatListEntry::Row(Row::Msg {
            idx: 0,
            run: vec![0],
            mine: false,
            system: false,
            show_avatar: true,
            show_sender: false,
            first_of_group: true,
            last_of_group: true,
        }),
        ChatListEntry::Row(Row::Msg {
            idx: 1,
            run: vec![1],
            mine: true,
            system: false,
            show_avatar: false,
            show_sender: false,
            first_of_group: true,
            last_of_group: true,
        }),
    ];

    // Starting on a non-message entry (Day divider) advances to the next message with 0px offset.
    assert_eq!(
        resolve_scroll_anchor_from_entries(
            ListOffset {
                item_ix: 1,
                offset_in_item: px(18.0),
            },
            &entries,
            &messages,
        ),
        Some(("m_01".to_string(), 1_000, px(0.0)))
    );

    // Starting directly on a message entry preserves its pixel offset.
    assert_eq!(
        resolve_scroll_anchor_from_entries(
            ListOffset {
                item_ix: 3,
                offset_in_item: px(24.0),
            },
            &entries,
            &messages,
        ),
        Some(("m_02".to_string(), 2_000, px(24.0)))
    );

    // Out-of-bounds index safely returns None without panicking.
    assert_eq!(
        resolve_scroll_anchor_from_entries(
            ListOffset {
                item_ix: 99,
                offset_in_item: px(0.0),
            },
            &entries,
            &messages,
        ),
        None
    );
}

#[test]
fn prepended_older_anchor_resolves_boundary_key_past_new_dividers() {
    let old_first = domain::Message {
        id: "m_10".into(),
        cli_id: "c_10".into(),
        ts: 2_000,
        ..Default::default()
    };
    let boundary_key = msg_boundary_key(&old_first);
    let older_1 = domain::Message {
        id: "m_01".into(),
        cli_id: "c_01".into(),
        ts: 1_000,
        ..Default::default()
    };
    let older_2 = domain::Message {
        id: "m_02".into(),
        cli_id: "c_02".into(),
        ts: 1_100,
        ..Default::default()
    };
    let messages = vec![older_1, older_2, old_first];
    let entries = vec![
        ChatListEntry::LoadOlder,
        ChatListEntry::Row(Row::Day { ts: 1_000 }),
        ChatListEntry::Row(Row::Msg {
            idx: 0,
            run: vec![0, 1],
            mine: false,
            system: false,
            show_avatar: true,
            show_sender: false,
            first_of_group: true,
            last_of_group: true,
        }),
        ChatListEntry::Row(Row::Day { ts: 2_000 }),
        ChatListEntry::Row(Row::Msg {
            idx: 2,
            run: vec![2],
            mine: false,
            system: false,
            show_avatar: true,
            show_sender: false,
            first_of_group: true,
            last_of_group: true,
        }),
    ];
    assert_eq!(
        resolve_prepended_anchor_index(&messages, &entries, &boundary_key),
        Some(4)
    );
}
