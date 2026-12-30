//! Group messages into display rows: day dividers, 30-minute time markers,
//! sticker clusters (< 60s), photo/video albums, and same-sender grouping (< 5 minutes).

use std::collections::{HashMap, HashSet};

use time::UtcOffset;
use zalo_content::rich::RichSource;
use zalo_domain::model::Message;

use crate::design::format::day_of;
use crate::design::json_light::JsonVal;
use crate::features::chat::bubbles::meta::{
    is_groupable_photo_msg, photo_caption_of_msg, photo_group_meta_of, poll_of,
};
use crate::features::chat::rows_pairing::is_phone_contact_pair;

/// Max gap between 2 messages from the same sender to merge into one group (5 minutes).
pub const GROUP_GAP_MS: i64 = 5 * 60 * 1000;
/// Max gap between 2 consecutive stickers in a cluster (60 seconds).
pub const STICKER_GAP_MS: i64 = 60 * 1000;
/// Max gap between 2 consecutive photos without `group_layout_id` to cluster together (12 seconds).
pub const PHOTO_GAP_MS: i64 = 12 * 1000;
/// Threshold for inserting a time divider between two same-day rows (30 minutes).
pub const TIME_GAP_MS: i64 = 30 * 60 * 1000;

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Day {
        ts: i64,
    },
    Time {
        ts: i64,
    },
    /// Collapsed consecutive undecryptable end-to-end encrypted messages on the same day.
    E2eeGroup {
        indices: Vec<usize>,
        first_ts: i64,
        last_ts: i64,
    },
    Msg {
        idx: usize,
        run: Vec<usize>,
        mine: bool,
        system: bool,
        show_avatar: bool,
        show_sender: bool,
        first_of_group: bool,
        last_of_group: bool,
    },
}

fn webcontent_has_system_action(raw: &str) -> bool {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return false;
    }
    let Some(v) = JsonVal::parse(trimmed) else {
        return false;
    };
    let is_sys_action = |act: &str| {
        act == "msginfo.actionlist"
            || act.starts_with("action.group.create.reminder")
            || act.starts_with("action.group.edit.reminder")
            || act.starts_with("action.group.delete.reminder")
            || act.starts_with("action.task.")
            || act.starts_with("action.friend.")
            || act.starts_with("action.msg.pin")
            || act.starts_with("action.msg.unpin")
    };
    let top_act = v.str_field("action");
    if is_sys_action(top_act.trim()) {
        return true;
    }
    if v.num_field("templateId") == 11397
        || v.str_field("href").contains("templateId=11397")
        || v.str_field("url").contains("templateId=11397")
    {
        return true;
    }
    if let Some(params) = v.nested_json("params") {
        let p_act = params.str_field("action");
        if is_sys_action(p_act.trim()) {
            return true;
        }
        if let Some(custom_act) = params
            .pointer("/customMsg/action")
            .and_then(JsonVal::as_str)
            && is_sys_action(custom_act.trim())
        {
            return true;
        }
    }
    false
}

/// System message: pin/unpin/reminder/todo/new friend centered, no bubble, no avatar.
pub fn is_system(m: &Message) -> bool {
    if m.kind == "system"
        || m.kind == "group.event"
        || m.kind == "msginfo.actionlist"
        || m.kind == "15"
        || m.kind.starts_with("action.")
    {
        return true;
    }
    if m.kind == "chat.list.action" {
        let is_oa_card = m
            .rich
            .as_ref()
            .is_some_and(|r| r.renderable() && r.source != RichSource::ActionText);
        return !is_oa_card;
    }
    if matches!(m.kind.as_str(), "chat.webcontent" | "chat.webcontent.v2")
        && m.attachment.is_none()
        && m.sticker.is_none()
    {
        let is_media_rich_card = m.rich.as_ref().is_some_and(|r| {
            r.renderable()
                && r.source != RichSource::ActionText
                && (!r.banner.trim().is_empty() || !r.blocks.is_empty())
        });
        if !is_media_rich_card && webcontent_has_system_action(&m.raw) {
            return true;
        }
    }
    false
}

/// True when `m` is an undecryptable Signal Protocol v3 E2EE placeholder message.
pub fn is_undecryptable_e2ee(m: &Message) -> bool {
    m.sticker.is_none()
        && m.attachment.is_none()
        && !m.recalled
        && m.kind != "recall"
        && m.kind != "chat.undo"
        && !is_system(m)
        && zalo_content::text::is_e2ee_message(&m.kind, &m.text, &m.raw)
}

/// Grouping key: same direction + prefer matching `sender_uid`, fallback to `sender`.
pub fn same_sender(a: &Message, b: &Message) -> bool {
    if a.mine != b.mine {
        return false;
    }
    if a.mine {
        return true;
    }
    let ua = a.sender_uid.trim();
    let ub = b.sender_uid.trim();
    let ua = if ua == "0" { "" } else { ua };
    let ub = if ub == "0" { "" } else { ub };
    if !ua.is_empty() || !ub.is_empty() {
        return !ua.is_empty() && ua == ub;
    }
    let sa = a.sender.trim();
    let sb = b.sender.trim();
    if sa.is_empty() || sb.is_empty() {
        return false;
    }
    sa == sb
}

/// Same sender, under 5 minutes apart, same calendar day under `offset`.
pub fn same_group(a: &Message, b: &Message, offset: UtcOffset) -> bool {
    if !same_sender(a, b) {
        return false;
    }
    if a.ts <= 0 || b.ts <= 0 {
        return true;
    }
    if day_of(a.ts, offset) != day_of(b.ts, offset) {
        return false;
    }
    (b.ts - a.ts).abs() < GROUP_GAP_MS
}

/// Build the display row list from messages sorted by ascending `ts`.
pub fn build_rows(messages: &[Message], is_group: bool, offset: UtcOffset) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::with_capacity(messages.len() + 4);
    if messages.is_empty() {
        return out;
    }

    let mut latest_poll: HashMap<i64, (i64, usize)> = HashMap::new();
    for (idx, m) in messages.iter().enumerate() {
        if let Some(id) = poll_of(m).map(|p| p.poll_id).filter(|id| *id > 0) {
            let e = latest_poll.entry(id).or_insert((m.ts, idx));
            if m.ts > e.0 {
                *e = (m.ts, idx);
            }
        }
    }
    let poll_keep: HashSet<usize> = latest_poll.values().map(|(_, i)| *i).collect();

    out.push(Row::Day { ts: messages[0].ts });

    let mut prev_end_ts = messages[0].ts;
    let mut i = 0usize;
    while i < messages.len() {
        let m = &messages[i];
        if let Some(id) = poll_of(m).map(|p| p.poll_id).filter(|id| *id > 0)
            && !poll_keep.contains(&i)
        {
            let _ = id;
            i += 1;
            continue;
        }
        let mine = m.mine;

        if is_system(m) {
            push_dividers(&mut out, messages, i, prev_end_ts, offset);
            out.push(Row::Msg {
                idx: i,
                run: vec![i],
                mine: false,
                system: true,
                show_avatar: false,
                show_sender: false,
                first_of_group: true,
                last_of_group: true,
            });
            prev_end_ts = m.ts;
            i += 1;
            continue;
        }

        if is_undecryptable_e2ee(m) {
            let mut indices = vec![i];
            let mut j = i;
            while j + 1 < messages.len() {
                let n = &messages[j + 1];
                if !is_undecryptable_e2ee(n) {
                    break;
                }
                if day_of(n.ts, offset) != day_of(m.ts, offset) {
                    break;
                }
                indices.push(j + 1);
                j += 1;
            }
            if indices.len() >= 2 {
                let first_ts = messages[i].ts;
                let last_ts = messages[j].ts;
                push_dividers(&mut out, messages, i, prev_end_ts, offset);
                out.push(Row::E2eeGroup {
                    indices,
                    first_ts,
                    last_ts,
                });
                prev_end_ts = last_ts;
                i = j + 1;
                continue;
            }
        }

        if m.sticker.is_some() {
            let mut run = vec![i];
            let mut j = i;
            while j + 1 < messages.len() {
                let n = &messages[j + 1];
                if n.sticker.is_none() || !same_sender(m, n) {
                    break;
                }
                if day_of(n.ts, offset) != day_of(m.ts, offset) {
                    break;
                }
                if n.ts - messages[j].ts > STICKER_GAP_MS {
                    break;
                }
                run.push(j + 1);
                j += 1;
            }
            let last = *run.last().unwrap_or(&i);
            push_dividers(&mut out, messages, i, prev_end_ts, offset);
            out.push(Row::Msg {
                idx: last,
                run,
                mine,
                system: false,
                show_avatar: !mine,
                show_sender: !mine && is_group,
                first_of_group: true,
                last_of_group: true,
            });
            prev_end_ts = messages[last].ts;
            i = j + 1;
            continue;
        }

        if is_groupable_photo_msg(m) {
            let gid = photo_group_meta_of(&m.raw).map(|pg| pg.group_id);
            let mut run = vec![i];
            let mut j = i;
            if let Some(ref g0) = gid {
                while j + 1 < messages.len() {
                    let n = &messages[j + 1];
                    if !is_groupable_photo_msg(n) || !same_sender(m, n) {
                        break;
                    }
                    let ngid = photo_group_meta_of(&n.raw).map(|pg| pg.group_id);
                    if ngid.as_deref() != Some(g0.as_str()) {
                        break;
                    }
                    run.push(j + 1);
                    j += 1;
                }
                if run.len() > 1 {
                    run.sort_by_key(|&k| {
                        (
                            photo_group_meta_of(&messages[k].raw)
                                .map(|pg| pg.total)
                                .unwrap_or(k),
                            k,
                        )
                    });
                }
            } else if photo_caption_of_msg(m).is_empty() {
                while j + 1 < messages.len() && run.len() < 12 {
                    let n = &messages[j + 1];
                    if !is_groupable_photo_msg(n) || !same_sender(m, n) {
                        break;
                    }
                    if photo_group_meta_of(&n.raw).is_some() {
                        break;
                    }
                    if day_of(n.ts, offset) != day_of(m.ts, offset) {
                        break;
                    }
                    if (n.ts - messages[j].ts).abs() > PHOTO_GAP_MS {
                        break;
                    }
                    run.push(j + 1);
                    j += 1;
                    if !photo_caption_of_msg(n).is_empty() {
                        break;
                    }
                }
            }
            if run.len() > 1 {
                let end_idx = j;
                let first = i == 0
                    || is_system(&messages[i - 1])
                    || messages[i - 1].sticker.is_some()
                    || !same_group(&messages[i - 1], m, offset);
                let last = end_idx + 1 >= messages.len()
                    || is_system(&messages[end_idx + 1])
                    || messages[end_idx + 1].sticker.is_some()
                    || !same_group(&messages[end_idx], &messages[end_idx + 1], offset);
                push_dividers(&mut out, messages, i, prev_end_ts, offset);
                out.push(Row::Msg {
                    idx: end_idx,
                    run,
                    mine,
                    system: false,
                    show_avatar: !mine && first,
                    show_sender: !mine && is_group && first,
                    first_of_group: first,
                    last_of_group: last,
                });
                prev_end_ts = messages[end_idx].ts;
                i = end_idx + 1;
                continue;
            }
        }

        if i + 1 < messages.len()
            && is_phone_contact_pair(
                m,
                &messages[i + 1],
                offset,
                is_system(m),
                is_system(&messages[i + 1]),
            )
        {
            let end_idx = i + 1;
            let first = i == 0
                || is_system(&messages[i - 1])
                || messages[i - 1].sticker.is_some()
                || !same_group(&messages[i - 1], m, offset);
            let last = end_idx + 1 >= messages.len()
                || is_system(&messages[end_idx + 1])
                || messages[end_idx + 1].sticker.is_some()
                || !same_group(&messages[end_idx], &messages[end_idx + 1], offset);
            push_dividers(&mut out, messages, i, prev_end_ts, offset);
            out.push(Row::Msg {
                idx: end_idx,
                run: vec![i, end_idx],
                mine,
                system: false,
                show_avatar: !mine && first,
                show_sender: !mine && is_group && first,
                first_of_group: first,
                last_of_group: last,
            });
            prev_end_ts = messages[end_idx].ts;
            i = end_idx + 1;
            continue;
        }

        let first = i == 0
            || is_system(&messages[i - 1])
            || messages[i - 1].sticker.is_some()
            || !same_group(&messages[i - 1], m, offset);
        let last = i + 1 >= messages.len()
            || is_system(&messages[i + 1])
            || messages[i + 1].sticker.is_some()
            || !same_group(m, &messages[i + 1], offset);
        push_dividers(&mut out, messages, i, prev_end_ts, offset);
        out.push(Row::Msg {
            idx: i,
            run: vec![i],
            mine,
            system: false,
            show_avatar: !mine && first,
            show_sender: !mine && is_group && first,
            first_of_group: first,
            last_of_group: last,
        });
        prev_end_ts = m.ts;
        i += 1;
    }

    out
}

/// Return all message indices belonging to the same image/video album cluster containing `idx`.
pub fn media_run_for_idx(
    messages: &[Message],
    is_group: bool,
    idx: usize,
    offset: UtcOffset,
) -> Vec<usize> {
    if idx >= messages.len() {
        return Vec::new();
    }
    if !is_groupable_photo_msg(&messages[idx]) {
        return vec![idx];
    }
    for row in build_rows(messages, is_group, offset) {
        if let Row::Msg { run, .. } = row
            && run.len() > 1
            && run.contains(&idx)
        {
            return run;
        }
    }
    vec![idx]
}

fn push_dividers(
    out: &mut Vec<Row>,
    messages: &[Message],
    start: usize,
    prev_end_ts: i64,
    offset: UtcOffset,
) {
    let Some(head) = messages.get(start) else {
        return;
    };
    if out.len() <= 1 || prev_end_ts <= 0 || head.ts <= 0 {
        return;
    }
    if day_of(head.ts, offset) != day_of(prev_end_ts, offset) {
        out.push(Row::Day { ts: head.ts });
    } else if head.ts - prev_end_ts >= TIME_GAP_MS {
        out.push(Row::Time { ts: head.ts });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zalo_domain::model::{Attachment, Message};

    const OFF: UtcOffset = UtcOffset::UTC;

    fn msg(ts: i64, mine: bool, sender: &str, text: &str) -> Message {
        Message {
            ts,
            mine,
            sender: sender.into(),
            text: text.into(),
            kind: "webchat".into(),
            ..Default::default()
        }
    }

    fn sticker(ts: i64, mine: bool, sender: &str) -> Message {
        Message {
            ts,
            mine,
            sender: sender.into(),
            kind: "chat.sticker".into(),
            sticker: Some((ts, 1)),
            ..Default::default()
        }
    }

    fn rows_msg_indices(rows: &[Row]) -> Vec<usize> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Msg { idx, .. } => Some(*idx),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn first_row_always_gets_day_divider() {
        let list = vec![msg(1_700_000_000_000, false, "A", "hi")];
        let rows = build_rows(&list, false, OFF);
        assert_eq!(
            rows[0],
            Row::Day {
                ts: 1_700_000_000_000
            }
        );
        assert_eq!(rows_msg_indices(&rows), vec![0]);
    }

    #[test]
    fn groups_same_sender_within_five_minutes() {
        let t0 = 1_700_000_100_000;
        let list = vec![
            msg(t0, false, "A", "1"),
            msg(t0 + 10_000, false, "A", "2"),
            msg(t0 + 6 * 60_000, false, "A", "3"),
        ];
        let rows = build_rows(&list, true, OFF);
        let first = rows
            .iter()
            .find(|r| matches!(r, Row::Msg { idx: 0, .. }))
            .unwrap();
        let second = rows
            .iter()
            .find(|r| matches!(r, Row::Msg { idx: 1, .. }))
            .unwrap();
        let third = rows
            .iter()
            .find(|r| matches!(r, Row::Msg { idx: 2, .. }))
            .unwrap();
        assert!(matches!(
            first,
            Row::Msg {
                show_avatar: true,
                show_sender: true,
                ..
            }
        ));
        assert!(matches!(
            second,
            Row::Msg {
                show_avatar: false,
                show_sender: false,
                ..
            }
        ));
        assert!(matches!(
            third,
            Row::Msg {
                show_avatar: true,
                show_sender: true,
                ..
            }
        ));
    }

    #[test]
    fn different_senders_do_not_group() {
        let t0 = 1_700_000_100_000;
        let list = vec![msg(t0, false, "A", "1"), msg(t0 + 1_000, false, "B", "2")];
        let rows = build_rows(&list, true, OFF);
        assert!(rows.iter().all(|r| matches!(
            r,
            Row::Msg {
                show_avatar: true,
                show_sender: true,
                ..
            } | Row::Day { .. }
        )));
    }

    #[test]
    fn inserts_time_divider_after_thirty_minutes_same_day() {
        let t0 = 1_730_000_400_000;
        let list = vec![
            msg(t0, false, "A", "1"),
            msg(t0 + 31 * 60_000, true, "", "2"),
        ];
        let rows = build_rows(&list, false, OFF);
        assert!(rows.iter().any(|r| matches!(r, Row::Time { .. })));
    }

    #[test]
    fn clusters_stickers_within_sixty_seconds() {
        let t0 = 1_700_000_100_000;
        let list = vec![
            sticker(t0, false, "A"),
            sticker(t0 + 30_000, false, "A"),
            sticker(t0 + 45_000, false, "A"),
            sticker(t0 + 200_000, false, "A"),
        ];
        let rows = build_rows(&list, true, OFF);
        let clusters: Vec<&Vec<usize>> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Msg { run, .. } if run.len() > 1 => Some(run),
                _ => None,
            })
            .collect();
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0], &vec![0, 1, 2]);
        assert_eq!(rows_msg_indices(&rows), vec![2, 3]);
    }

    #[test]
    fn system_message_has_no_avatar_or_sender() {
        let t0 = 1_700_000_100_000;
        let mut sys = msg(t0 + 5_000, false, "", "pinned a message");
        sys.kind = "chat.list.action".into();
        let list = vec![msg(t0, false, "A", "hi"), sys];
        let rows = build_rows(&list, true, OFF);
        let sys_row = rows
            .iter()
            .find(|r| matches!(r, Row::Msg { idx: 1, .. }))
            .unwrap();
        assert!(matches!(
            sys_row,
            Row::Msg {
                system: true,
                show_avatar: false,
                show_sender: false,
                ..
            }
        ));
    }

    #[test]
    fn only_first_row_in_cluster_shows_avatar_and_sender() {
        let t0 = 1_700_000_100_000;
        let list = vec![
            msg(t0, false, "A", "1"),
            msg(t0 + 10_000, false, "A", "2"),
            msg(t0 + 20_000, false, "A", "3"),
        ];
        let rows = build_rows(&list, true, OFF);
        let flags: Vec<(bool, bool, bool)> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Msg {
                    mine,
                    show_avatar,
                    show_sender,
                    ..
                } => Some((*mine, *show_avatar, *show_sender)),
                _ => None,
            })
            .collect();
        assert_eq!(
            flags,
            vec![
                (false, true, true),
                (false, false, false),
                (false, false, false)
            ]
        );
    }

    #[test]
    fn outgoing_messages_hide_sender_name_and_avatar() {
        let t0 = 1_700_000_100_000;
        let list = vec![msg(t0, true, "", "1"), msg(t0 + 1_000, true, "", "2")];
        let rows = build_rows(&list, true, OFF);
        for row in rows.iter().filter(|r| matches!(r, Row::Msg { .. })) {
            if let Row::Msg {
                mine,
                show_avatar,
                show_sender,
                ..
            } = row
            {
                assert!(mine);
                assert!(!show_avatar);
                assert!(!show_sender);
            }
        }
    }

    #[test]
    fn sender_label_shown_only_in_group_chats() {
        let t0 = 1_700_000_100_000;
        let rows = build_rows(&[msg(t0, false, "An", "hi")], false, OFF);
        assert!(matches!(
            rows.iter().find(|r| matches!(r, Row::Msg { .. })).unwrap(),
            Row::Msg {
                show_avatar: true,
                show_sender: false,
                ..
            }
        ));
        let rows = build_rows(&[msg(t0, false, "An", "hi")], true, OFF);
        assert!(matches!(
            rows.iter().find(|r| matches!(r, Row::Msg { .. })).unwrap(),
            Row::Msg {
                show_avatar: true,
                show_sender: true,
                ..
            }
        ));
    }

    fn photo(ts: i64, mine: bool, sender: &str, caption: &str, raw: &str) -> Message {
        Message {
            ts,
            mine,
            sender: sender.into(),
            text: "[Ảnh]".into(),
            kind: "chat.photo".into(),
            raw: raw.into(),
            attachment: Some(Attachment {
                kind: "image".into(),
                url: "https://example.com/a.jpg".into(),
                thumb: "https://example.com/t.jpg".into(),
                href: "https://example.com/a.jpg".into(),
                title: caption.into(),
                size: 0,
                detail: caption.into(),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn photo_album_groups_by_group_layout_id_and_sorts_by_id_in_group() {
        let t0 = 1_700_000_100_000;
        let p2 = photo(
            t0 + 100,
            true,
            "",
            "Caption",
            r#"{"params":"{\"group_layout_id\":\"999\",\"id_in_group\":1,\"total_item_in_group\":2}"}"#,
        );
        let p1 = photo(
            t0 + 200,
            true,
            "",
            "",
            r#"{"params":"{\"group_layout_id\":\"999\",\"id_in_group\":0,\"total_item_in_group\":2}"}"#,
        );
        let rows = build_rows(&[p2, p1], false, OFF);
        let msg_rows: Vec<_> = rows
            .iter()
            .filter(|r| matches!(r, Row::Msg { .. }))
            .collect();
        assert_eq!(msg_rows.len(), 1);
        match msg_rows[0] {
            Row::Msg { run, .. } => assert_eq!(run, &vec![1, 0]),
            _ => unreachable!(),
        }
    }

    #[test]
    fn consecutive_photos_with_trailing_caption_group_into_one_cluster() {
        let t0 = 1_700_000_100_000;
        let msgs = vec![
            photo(t0, true, "", "", "{}"),
            photo(t0 + 300, true, "", "", "{}"),
            photo(t0 + 500, true, "", "hey", "{}"),
            photo(t0 + 900, true, "", "", "{}"),
        ];
        let rows = build_rows(&msgs, false, OFF);
        let msg_rows: Vec<_> = rows
            .iter()
            .filter(|r| matches!(r, Row::Msg { .. }))
            .collect();
        assert_eq!(msg_rows.len(), 2);
        match msg_rows[0] {
            Row::Msg { run, .. } => assert_eq!(run, &vec![0, 1, 2]),
            _ => unreachable!(),
        }
    }

    #[test]
    fn distinct_sender_uids_with_identical_display_name_do_not_group() {
        let t0 = 1_700_000_100_000;
        let mut m1 = msg(t0, false, "Minh", "Hello");
        m1.sender_uid = "100001".into();
        let mut m2 = msg(t0 + 4_000, false, "Minh", "Also Minh");
        m2.sender_uid = "100002".into();

        assert!(!same_sender(&m1, &m2));
        assert!(!same_group(&m1, &m2, OFF));

        let rows = build_rows(&[m1, m2], true, OFF);
        let flags: Vec<(bool, bool, bool, bool)> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Msg {
                    show_avatar,
                    show_sender,
                    first_of_group,
                    last_of_group,
                    ..
                } => Some((*show_avatar, *show_sender, *first_of_group, *last_of_group)),
                _ => None,
            })
            .collect();
        assert_eq!(
            flags,
            vec![(true, true, true, true), (true, true, true, true)]
        );
    }

    #[test]
    fn same_sender_uid_groups_even_when_display_name_changes() {
        let t0 = 1_700_000_100_000;
        let mut m1 = msg(t0, false, "Minh", "Msg 1");
        m1.sender_uid = "100001".into();
        let mut m2 = msg(t0 + 4_000, false, "Minh Nguyen", "Msg 2");
        m2.sender_uid = "100001".into();

        assert!(same_sender(&m1, &m2));
        assert!(same_group(&m1, &m2, OFF));
    }

    #[test]
    fn multi_video_and_photo_album_resolves_full_media_run() {
        let t0 = 1_700_000_200_000;
        let mk_media = |ts: i64, kind: &str, att_kind: &str, url: &str| Message {
            ts,
            mine: true,
            kind: kind.into(),
            attachment: Some(Attachment {
                kind: att_kind.into(),
                url: url.into(),
                href: url.into(),
                thumb: url.into(),
                title: String::new(),
                size: 0,
                detail: String::new(),
            }),
            ..Default::default()
        };
        let msgs = vec![
            msg(t0 - 10_000, true, "", "Intro"),
            mk_media(t0, "chat.video.msg", "video", "https://cdn.zadn.vn/v1.mp4"),
            mk_media(
                t0 + 1_000,
                "chat.video.msg",
                "video",
                "https://cdn.zadn.vn/v2.mp4",
            ),
            mk_media(
                t0 + 2_000,
                "chat.photo",
                "image",
                "https://cdn.zadn.vn/p3.jpg",
            ),
        ];
        assert_eq!(media_run_for_idx(&msgs, false, 0, OFF), vec![0]);
        assert_eq!(media_run_for_idx(&msgs, false, 1, OFF), vec![1, 2, 3]);
        assert_eq!(media_run_for_idx(&msgs, false, 2, OFF), vec![1, 2, 3]);
        assert_eq!(media_run_for_idx(&msgs, false, 3, OFF), vec![1, 2, 3]);
    }

    #[test]
    fn is_system_rejects_peer_webchat_and_recall_spoofs() {
        let spoof_pin = Message {
            kind: "webchat".into(),
            text: "Admin pinned a message".into(),
            raw: r#"{"msg":"action.msg.pin msginfo.actionlist forceShowMsgInfo"}"#.into(),
            ..Default::default()
        };
        assert!(!is_system(&spoof_pin));

        let spoof_recall = Message {
            kind: "recall".into(),
            text: "You are now friends".into(),
            ..Default::default()
        };
        assert!(!is_system(&spoof_recall));

        let auth_action = Message {
            kind: "chat.list.action".into(),
            text: "Minh pinned a message".into(),
            ..Default::default()
        };
        assert!(is_system(&auth_action));

        let webcontent_rem = Message {
            kind: "chat.webcontent".into(),
            raw: r#"{"action":"action.group.create.reminder"}"#.into(),
            ..Default::default()
        };
        assert!(is_system(&webcontent_rem));
    }

    #[test]
    fn consecutive_same_day_e2ee_messages_collapse_into_compact_group() {
        let mk_e2ee = |ts: i64| Message {
            kind: "webchat".into(),
            text: zalo_content::text::E2EE_PLACEHOLDER_VI.into(),
            ts,
            ..Default::default()
        };
        let plain = Message {
            kind: "webchat".into(),
            text: "Hello".into(),
            ts: 1_700_000_000_000,
            ..Default::default()
        };
        let msgs = vec![
            plain,
            mk_e2ee(1_700_000_010_000),
            mk_e2ee(1_700_000_020_000),
            mk_e2ee(1_700_000_030_000),
        ];
        let rows = build_rows(&msgs, false, UtcOffset::UTC);
        let grp = rows.iter().find(|r| matches!(r, Row::E2eeGroup { .. }));
        assert_eq!(
            grp,
            Some(&Row::E2eeGroup {
                indices: vec![1, 2, 3],
                first_ts: 1_700_000_010_000,
                last_ts: 1_700_000_030_000,
            })
        );
    }
}
