//! Adjacent `[phone text] + [contact card]` pairing logic for chat row clustering.

use time::UtcOffset;
use zalo_content::text::phone::{extract_vn_phones, normalize_vn_phone};
use zalo_domain::model::{Attachment, Message};

use super::rows::same_group;

/// Return normalized Vietnamese phone numbers contained in a plain text message,
/// or an empty vector when the message is not an eligible plain text message.
pub(super) fn plain_message_phones(m: &Message, is_sys: bool) -> Vec<String> {
    if is_sys
        || m.recalled
        || m.hidden
        || m.sticker.is_some()
        || m.attachment.is_some()
        || m.rich.is_some()
        || m.rtf.is_some()
        || m.kind == "recall"
        || m.kind == "chat.undo"
    {
        return Vec::new();
    }
    extract_vn_phones(&m.text)
        .into_iter()
        .map(|pm| pm.normalized)
        .collect()
}

/// Return the canonical `0XXXXXXXXX` phone number when `m` is an eligible contact card message.
pub(super) fn contact_card_phone(m: &Message, is_sys: bool) -> Option<String> {
    if is_sys
        || m.recalled
        || m.hidden
        || m.sticker.is_some()
        || m.rich.is_some()
        || m.kind == "recall"
        || m.kind == "chat.undo"
    {
        return None;
    }
    let att = m.attachment.as_ref()?;
    if att.kind != "contact" {
        return None;
    }
    normalize_vn_phone(&att.detail)
}

/// Return `true` when two consecutive messages from the same sender within `GROUP_GAP_MS`
/// form a `[text containing normalized phone P]` + `[contact card matching P]` pair (either order).
pub(super) fn is_phone_contact_pair(
    a: &Message,
    b: &Message,
    offset: UtcOffset,
    is_sys_a: bool,
    is_sys_b: bool,
) -> bool {
    if !same_group(a, b, offset) {
        return false;
    }
    let phones_a = plain_message_phones(a, is_sys_a);
    if !phones_a.is_empty()
        && let Some(p_b) = contact_card_phone(b, is_sys_b)
        && phones_a.iter().any(|p| p == &p_b)
    {
        return true;
    }
    let phones_b = plain_message_phones(b, is_sys_b);
    if !phones_b.is_empty()
        && let Some(p_a) = contact_card_phone(a, is_sys_a)
        && phones_b.iter().any(|p| p == &p_a)
    {
        return true;
    }
    false
}

/// Order a paired `[text, contact]` cluster as `(text_msg, contact_msg, contact_att)` so the
/// contact card always renders cleanly beneath the phone message.
pub fn split_phone_contact_pair<'a>(
    a: &'a Message,
    b: &'a Message,
) -> Option<(&'a Message, &'a Message, &'a Attachment)> {
    if let Some(att_b) = b.attachment.as_ref().filter(|att| att.kind == "contact")
        && a.attachment.is_none()
    {
        return Some((a, b, att_b));
    }
    if let Some(att_a) = a.attachment.as_ref().filter(|att| att.kind == "contact")
        && b.attachment.is_none()
    {
        return Some((b, a, att_a));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::chat::rows::{GROUP_GAP_MS, Row, build_rows};
    use zalo_domain::model::Attachment;

    const OFF: UtcOffset = UtcOffset::UTC;

    fn text_msg(ts: i64, mine: bool, sender_uid: &str, text: &str) -> Message {
        Message {
            ts,
            mine,
            sender: "User".into(),
            sender_uid: sender_uid.into(),
            text: text.into(),
            kind: "webchat".into(),
            ..Default::default()
        }
    }

    fn contact_msg(ts: i64, mine: bool, sender_uid: &str, name: &str, phone: &str) -> Message {
        Message {
            ts,
            mine,
            sender: "User".into(),
            sender_uid: sender_uid.into(),
            text: "[Danh thiếp]".into(),
            kind: "chat.recommended".into(),
            attachment: Some(Attachment {
                kind: "contact".into(),
                title: name.into(),
                detail: phone.into(),
                href: "999888".into(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn pairs_phone_text_followed_by_matching_contact_card() {
        let t0 = 1_700_000_100_000;
        let msgs = vec![
            text_msg(t0, false, "u1", "Số bạn An là +84 912-345-678 nhé"),
            contact_msg(t0 + 2_000, false, "u1", "An", "0912345678"),
        ];
        let rows = build_rows(&msgs, true, OFF);
        let msg_rows: Vec<&Row> = rows
            .iter()
            .filter(|r| matches!(r, Row::Msg { .. }))
            .collect();
        assert_eq!(msg_rows.len(), 1);
        assert_eq!(
            msg_rows[0],
            &Row::Msg {
                idx: 1,
                run: vec![0, 1],
                mine: false,
                system: false,
                show_avatar: true,
                show_sender: true,
                first_of_group: true,
                last_of_group: true,
            }
        );
        let pair = split_phone_contact_pair(&msgs[0], &msgs[1]).expect("paired");
        assert_eq!(pair.0.text, "Số bạn An là +84 912-345-678 nhé");
        assert_eq!(pair.2.title, "An");
    }

    #[test]
    fn pairs_contact_card_followed_by_matching_phone_text() {
        let t0 = 1_700_000_100_000;
        let msgs = vec![
            contact_msg(t0, true, "", "Binh", "038 123 4567"),
            text_msg(t0 + 3_000, true, "", "038.123.4567"),
        ];
        let rows = build_rows(&msgs, false, OFF);
        let msg_rows: Vec<&Row> = rows
            .iter()
            .filter(|r| matches!(r, Row::Msg { .. }))
            .collect();
        assert_eq!(msg_rows.len(), 1);
        assert_eq!(
            msg_rows[0],
            &Row::Msg {
                idx: 1,
                run: vec![0, 1],
                mine: true,
                system: false,
                show_avatar: false,
                show_sender: false,
                first_of_group: true,
                last_of_group: true,
            }
        );
        let pair = split_phone_contact_pair(&msgs[0], &msgs[1]).expect("paired");
        assert_eq!(pair.0.text, "038.123.4567");
        assert_eq!(pair.2.title, "Binh");
    }

    #[test]
    fn does_not_pair_when_phone_differs_sender_differs_or_gap_exceeded() {
        let t0 = 1_700_000_100_000;
        let diff_phone = vec![
            text_msg(t0, false, "u1", "0912345678"),
            contact_msg(t0 + 1_000, false, "u1", "An", "0987654321"),
        ];
        assert_eq!(
            build_rows(&diff_phone, true, OFF)
                .iter()
                .filter(|r| matches!(r, Row::Msg { .. }))
                .count(),
            2
        );

        let diff_sender = vec![
            text_msg(t0, false, "u1", "0912345678"),
            contact_msg(t0 + 1_000, false, "u2", "An", "0912345678"),
        ];
        assert_eq!(
            build_rows(&diff_sender, true, OFF)
                .iter()
                .filter(|r| matches!(r, Row::Msg { .. }))
                .count(),
            2
        );

        let too_far = vec![
            text_msg(t0, false, "u1", "0912345678"),
            contact_msg(t0 + GROUP_GAP_MS + 1_000, false, "u1", "An", "0912345678"),
        ];
        assert_eq!(
            build_rows(&too_far, true, OFF)
                .iter()
                .filter(|r| matches!(r, Row::Msg { .. }))
                .count(),
            2
        );
    }
}
