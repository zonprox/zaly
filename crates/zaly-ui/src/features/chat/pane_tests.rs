use super::{ChatListEntry, msg_boundary_key, resolve_prepended_anchor_index};
use crate::features::chat::rows::Row;
use zalo_domain::model as domain;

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
