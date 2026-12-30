//! Message composer feature slice (`ComposerView`, formatting, attachments, autocomplete).

mod attachments;
pub mod autocomplete;
mod contact_card_modal;
mod formatting;
mod suggestions;
mod view;

use zalo_domain::model as domain;

pub use autocomplete::{sticker_suggest_keyword, trailing_mention_query, trailing_shortcode_query};
pub use view::ComposerView;

/// Returns `true` when the active group restricts messaging (`lock_send_msg`)
/// and `my_uid` is neither creator, in `admin_ids`, nor marked `admin` in `members`.
pub fn is_composer_send_locked(
    is_group: bool,
    active_tid: Option<&str>,
    group: &domain::GroupInfo,
    my_uid: &str,
) -> bool {
    if !is_group || !group.settings.lock_send_msg {
        return false;
    }
    let Some(tid) = active_tid.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let gid = group.id.trim();
    if !gid.is_empty() && gid != tid {
        return false;
    }
    let me = my_uid.trim();
    me.is_empty()
        || !(group.creator_id.trim() == me
            || group.admin_ids.iter().any(|id| id.trim() == me)
            || group
                .members
                .iter()
                .any(|m| m.admin && (m.uid.trim() == me || m.global.trim() == me)))
}

/// Checks `lock_send_msg` against the active `group_info` or cached `group_info_cache` entry.
pub fn is_composer_send_locked_with_cache(
    is_group: bool,
    active_tid: Option<&str>,
    group_info: &domain::GroupInfo,
    cached_group: Option<&domain::GroupInfo>,
    my_uid: &str,
) -> bool {
    let Some(tid) = active_tid.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    if !is_group {
        return false;
    }
    let effective = if group_info.id.trim() == tid {
        group_info
    } else if let Some(cached) = cached_group {
        cached
    } else {
        group_info
    };
    is_composer_send_locked(true, Some(tid), effective, my_uid)
}

/// Returns `true` when the contact picker modal should be blocked/closed because the
/// active group is send-locked or its group info is still pending hydration.
pub fn is_contact_card_blocked(
    is_group: bool,
    active_tid: Option<&str>,
    group_info: &domain::GroupInfo,
    cached_group: Option<&domain::GroupInfo>,
    my_uid: &str,
) -> bool {
    if !is_group {
        return false;
    }
    let Some(tid) = active_tid.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let hydrated = if group_info.id.trim() == tid {
        Some(group_info)
    } else {
        cached_group
    };
    match hydrated {
        None => true,
        Some(g) => is_composer_send_locked(true, Some(tid), g, my_uid),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        is_composer_send_locked, is_composer_send_locked_with_cache, is_contact_card_blocked,
    };
    use zalo_content::rtf::{format_ordered_marker, format_unordered_marker};
    use zalo_domain::model as domain;
    use zaly_state::ComposerFmt;

    #[test]
    fn lock_send_msg_gates_regular_members_but_allows_admins_and_creator() {
        let mut group = domain::GroupInfo {
            id: "g1".into(),
            creator_id: "owner1".into(),
            admin_ids: vec!["admin1".into()],
            members: vec![domain::GroupMember {
                uid: "admin2".into(),
                admin: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        group.settings.lock_send_msg = true;

        assert!(!is_composer_send_locked(
            false,
            Some("g1"),
            &group,
            "member1"
        ));
        assert!(!is_composer_send_locked(
            true,
            Some("other_grp"),
            &group,
            "member1"
        ));
        assert!(!is_composer_send_locked(true, Some("g1"), &group, "owner1"));
        assert!(!is_composer_send_locked(true, Some("g1"), &group, "admin1"));
        assert!(!is_composer_send_locked(true, Some("g1"), &group, "admin2"));
        assert!(is_composer_send_locked(true, Some("g1"), &group, "member1"));
        assert!(is_composer_send_locked(true, Some("g1"), &group, ""));

        let stale_other = domain::GroupInfo {
            id: "g_other".into(),
            ..Default::default()
        };
        assert!(is_composer_send_locked_with_cache(
            true,
            Some("g1"),
            &stale_other,
            Some(&group),
            "member1"
        ));
        assert!(!is_composer_send_locked_with_cache(
            true,
            Some("g1"),
            &stale_other,
            Some(&group),
            "admin1"
        ));
        assert!(is_contact_card_blocked(
            true,
            Some("g1"),
            &stale_other,
            None,
            "member1"
        ));
        assert!(is_contact_card_blocked(
            true,
            Some("g1"),
            &stale_other,
            Some(&group),
            "member1"
        ));
        assert!(!is_contact_card_blocked(
            true,
            Some("g1"),
            &stale_other,
            Some(&group),
            "admin1"
        ));
    }

    #[test]
    fn nested_list_indent_newline_and_markers_preserve_levels() {
        let mut fmt = ComposerFmt::default();
        let text = "Item 1".to_string();
        fmt.toggle_line_list(&text, 0..text.len(), 2);
        assert_eq!(fmt.line_lists.get(&0).copied(), Some(2));
        assert_eq!(fmt.line_list_level(0), 0);

        let (t2, _) = fmt.indent_list_in_text(&text, 0..text.len(), 1);
        assert_eq!(fmt.line_list_level(0), 1);

        let (t3, cur3) = fmt
            .continue_list_on_newline(&t2, t2.len())
            .expect("continues ordered list on newline");
        let next_line = t3[..cur3].bytes().filter(|&b| b == b'\n').count();
        assert_eq!(next_line, 1);
        assert_eq!(fmt.line_lists.get(&next_line).copied(), Some(2));
        assert_eq!(fmt.line_list_level(next_line), 1);

        assert_eq!(format_ordered_marker(0, 1), "1.");
        assert_eq!(format_ordered_marker(1, 2), "b.");
        assert_eq!(format_ordered_marker(2, 3), "iii.");
        assert_eq!(format_ordered_marker(3, 1), "A.");
        assert_eq!(format_ordered_marker(4, 2), "II.");
        assert_eq!(format_unordered_marker(0), "•");
        assert_eq!(format_unordered_marker(1), "◦");
        assert_eq!(format_unordered_marker(2), "▪");
    }
}
