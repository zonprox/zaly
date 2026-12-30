//! Pure helpers for conversation filtering, stranger grouping, previews, and unread pills.

use std::collections::HashMap;

use gpui::Hsla;
use zalo_domain::i18n::Lang;
use zalo_domain::model as domain;
use zaly_state::ConversationStore;

use crate::design::icons::IconKind;
use crate::design::theme::hex;

pub const SIDEBAR_WIDTH_PX: f32 = 320.0;
pub const SIDEBAR_COMPACT_WIDTH_PX: f32 = 260.0;

/// Preview line kind when the last message is non-text: `(icon_key, vi_label)`.
pub fn preview_parts(last: &str) -> Option<(&'static str, &'static str)> {
    let trimmed = last.trim();
    if trimmed == zalo_content::text::E2EE_PLACEHOLDER_VI
        || zalo_content::text::is_e2ee_ciphertext(trimmed)
    {
        return Some(("lock", "Tin nhắn mã hoá đầu cuối"));
    }
    match trimmed {
        "[Sticker]" => Some(("sticker", "Sticker")),
        "[Ảnh]" | "[Hình ảnh]" => Some(("image", "Ảnh")),
        "[GIF]" => Some(("image", "GIF")),
        "[Video]" => Some(("video", "Video")),
        "[Tệp]" => Some(("file", "Tệp")),
        "[Tin nhắn thoại]" => Some(("mic", "Tin nhắn thoại")),
        "[Vị trí]" => Some(("pin-map", "Vị trí")),
        "[Danh thiếp]" => Some(("users", "Danh thiếp")),
        "[Cuộc gọi]" => Some(("phone", "Cuộc gọi")),
        "[Liên kết]" => Some(("link", "Liên kết")),
        "[Tin nhắn]" => Some(("message", "Tin nhắn")),
        _ => None,
    }
}

pub fn preview_icon_kind(key: &str) -> IconKind {
    match key {
        "lock" => IconKind::Lock,
        "sticker" => IconKind::Sticker,
        "image" => IconKind::Image,
        "video" => IconKind::Video,
        "file" => IconKind::File,
        "mic" => IconKind::Mic,
        "pin-map" => IconKind::MapPin,
        "users" => IconKind::Users,
        "phone" => IconKind::Phone,
        "link" => IconKind::Link,
        _ => IconKind::Chat,
    }
}

pub fn localize_preview(last: &str, lang: Lang) -> Option<&'static str> {
    let trimmed = last.trim();
    if trimmed == zalo_content::text::E2EE_PLACEHOLDER_VI
        || zalo_content::text::is_e2ee_ciphertext(trimmed)
    {
        return Some(if lang.is_en() {
            "[End-to-end encrypted message]"
        } else {
            zalo_content::text::E2EE_PLACEHOLDER_VI
        });
    }
    if !lang.is_en() {
        return None;
    }
    match trimmed {
        "[Sticker]" => Some("[Sticker]"),
        "[Ảnh]" | "[Hình ảnh]" => Some("[Photo]"),
        "[GIF]" => Some("[GIF]"),
        "[Video]" => Some("[Video]"),
        "[Tệp]" => Some("[File]"),
        "[Tin nhắn thoại]" => Some("[Voice message]"),
        "[Vị trí]" => Some("[Location]"),
        "[Danh thiếp]" => Some("[Contact card]"),
        "[Cuộc gọi]" => Some("[Call]"),
        "[Liên kết]" => Some("[Link]"),
        "[Tin nhắn]" => Some("[Message]"),
        _ => None,
    }
}

/// Conversation list tab classification: Other = archived conversations (`archivedchat`).
/// Muted threads remain in Focused with a muted bell indicator.
pub fn is_other_thread(t: &domain::Thread) -> bool {
    t.archived
}

/// Conversation with real activity to display in the sidebar list.
pub fn is_active_conversation(t: &domain::Thread, active_id: Option<&str>) -> bool {
    t.pinned
        || t.unread > 0
        || t.cloud
        || !t.last.trim().is_empty()
        || active_id.is_some_and(|aid| aid == t.id)
}

/// 1-1 conversation from a non-contact (grouped under "Messages from Strangers").
pub fn is_stranger_thread(t: &domain::Thread) -> bool {
    !t.is_friend && !t.group && !t.oa && !t.cloud && !t.pinned && !t.archived && !t.hidden
}

/// Display item in the sidebar conversation list.
#[derive(Clone, PartialEq, Debug)]
pub enum SidebarEntry {
    Thread(Box<domain::Thread>),
    StrangersGroup {
        count: usize,
        unread: i64,
        last_ts: i64,
        pinned: bool,
    },
}

/// Filter options passed to [`build_sidebar_entries`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SidebarFilterOpts {
    pub tab_other: bool,
    pub stranger_mode: bool,
    pub only_unread: bool,
    pub only_groups: bool,
    pub only_pinned: bool,
    pub active_label: Option<i64>,
    pub pin_strangers_group: bool,
}

/// Build display items for Focused/Other tabs or Strangers/Unread/Groups/Pinned/Labels filters.
pub fn build_sidebar_entries<T: std::borrow::Borrow<domain::Thread>>(
    visible_pool: &[T],
    opts: SidebarFilterOpts,
) -> Vec<SidebarEntry> {
    let SidebarFilterOpts {
        tab_other,
        stranger_mode,
        only_unread,
        only_groups,
        only_pinned,
        active_label,
        pin_strangers_group,
    } = opts;
    let matches_filters = |t: &domain::Thread| -> bool {
        (!only_unread || t.unread > 0)
            && (!only_groups || t.group)
            && (!only_pinned || t.pinned || t.cloud)
            && active_label
                .map(|lid| t.label_ids.contains(&lid))
                .unwrap_or(true)
    };

    if stranger_mode {
        let mut s_rows: Vec<&domain::Thread> = visible_pool
            .iter()
            .map(std::borrow::Borrow::borrow)
            .filter(|t| is_stranger_thread(t) && matches_filters(t))
            .collect();
        s_rows.sort_by_key(|t| std::cmp::Reverse(t.last_ts));
        return s_rows
            .into_iter()
            .map(|t| SidebarEntry::Thread(Box::new(t.clone())))
            .collect();
    }

    if tab_other {
        return visible_pool
            .iter()
            .map(std::borrow::Borrow::borrow)
            .filter(|t| is_other_thread(t) && matches_filters(t))
            .map(|t| SidebarEntry::Thread(Box::new(t.clone())))
            .collect();
    }

    if only_groups || only_pinned || active_label.is_some() {
        return visible_pool
            .iter()
            .map(std::borrow::Borrow::borrow)
            .filter(|t| matches_filters(t))
            .map(|t| SidebarEntry::Thread(Box::new(t.clone())))
            .collect();
    }

    if only_unread {
        return visible_pool
            .iter()
            .map(std::borrow::Borrow::borrow)
            .filter(|t| !is_other_thread(t) && matches_filters(t))
            .map(|t| SidebarEntry::Thread(Box::new(t.clone())))
            .collect();
    }

    let mut stranger_rows: Vec<&domain::Thread> = Vec::new();
    let mut entries: Vec<SidebarEntry> = Vec::new();
    for t in visible_pool
        .iter()
        .map(std::borrow::Borrow::borrow)
        .filter(|t| !is_other_thread(t))
    {
        if is_stranger_thread(t) {
            stranger_rows.push(t);
        } else {
            entries.push(SidebarEntry::Thread(Box::new(t.clone())));
        }
    }

    if !stranger_rows.is_empty() {
        let count = stranger_rows.len();
        let stranger_last_ts = stranger_rows.iter().map(|t| t.last_ts).max().unwrap_or(0);
        let stranger_unread: i64 = stranger_rows
            .iter()
            .filter(|t| !t.muted)
            .map(|t| t.unread.max(0))
            .sum();
        let insert_idx = if pin_strangers_group {
            0
        } else {
            entries
                .iter()
                .position(|e| match e {
                    SidebarEntry::Thread(t) => !t.pinned && t.last_ts < stranger_last_ts,
                    SidebarEntry::StrangersGroup { .. } => false,
                })
                .unwrap_or(entries.len())
        };
        entries.insert(
            insert_idx,
            SidebarEntry::StrangersGroup {
                count,
                unread: stranger_unread,
                last_ts: stranger_last_ts,
                pinned: pin_strangers_group,
            },
        );
    }

    entries
}

pub fn resolve_label_colors(label_ids: &[i64], map: &HashMap<i64, String>) -> Vec<String> {
    label_ids
        .iter()
        .filter_map(|lid| map.get(lid).cloned())
        .take(3)
        .collect()
}

pub fn parse_hex_color(raw: &str, fallback: Hsla) -> Hsla {
    zalo_content::color::parse_hex_rgb(raw)
        .map(hex)
        .unwrap_or(fallback)
}

pub fn short_sender_name(full: &str) -> String {
    let trimmed = full.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .split_whitespace()
        .last()
        .unwrap_or(trimmed)
        .to_string()
}

pub fn format_unread_pill(n: i64) -> String {
    if n > 99 {
        "99+".to_string()
    } else if n > 5 {
        "5+".to_string()
    } else {
        n.to_string()
    }
}

pub fn format_tab_unread(n: i64) -> String {
    if n > 99 {
        "99+".to_string()
    } else {
        n.to_string()
    }
}

pub fn push_recent_search(conv: &mut ConversationStore, tid: String) {
    if tid.is_empty() {
        return;
    }
    conv.recent_searches.retain(|x| x != &tid);
    conv.recent_searches.insert(0, tid);
    conv.recent_searches.truncate(10);
}

pub fn is_four_digit_pin(q: &str) -> bool {
    q.len() == 4 && q.chars().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(hidden: bool, muted: bool, archived: bool) -> domain::Thread {
        domain::Thread {
            hidden,
            muted,
            archived,
            ..Default::default()
        }
    }

    #[test]
    fn other_tab_classifies_archived_only() {
        assert!(!is_other_thread(&thread(false, false, false)));
        assert!(!is_other_thread(&thread(false, true, false)));
        assert!(is_other_thread(&thread(false, false, true)));
        assert!(is_other_thread(&thread(true, true, true)));
    }

    #[test]
    fn sidebar_shows_active_or_pinned_conversations_only() {
        let idle_friend = domain::Thread {
            id: "u1".into(),
            name: "Idle Friend".into(),
            ..Default::default()
        };
        assert!(!is_active_conversation(&idle_friend, None));
        assert!(is_active_conversation(&idle_friend, Some("u1")));

        let pinned_only = domain::Thread {
            id: "u2".into(),
            pinned: true,
            ..Default::default()
        };
        assert!(is_active_conversation(&pinned_only, None));

        let phantom = domain::Thread {
            id: "u3".into(),
            last_ts: 1_700_000_000_000,
            last: "   ".into(),
            ..Default::default()
        };
        assert!(!is_active_conversation(&phantom, None));
        assert!(is_active_conversation(&phantom, Some("u3")));

        let real_msg = domain::Thread {
            id: "u3b".into(),
            last_ts: 1_700_000_000_000,
            last: "Hello".into(),
            ..Default::default()
        };
        assert!(is_active_conversation(&real_msg, None));

        let unread_only = domain::Thread {
            id: "u3c".into(),
            unread: 2,
            ..Default::default()
        };
        assert!(is_active_conversation(&unread_only, None));

        let cloud = domain::Thread {
            id: "u4".into(),
            cloud: true,
            ..Default::default()
        };
        assert!(is_active_conversation(&cloud, None));
    }

    #[test]
    fn stranger_classification_excludes_friends_groups_oa_cloud_pinned_archived_hidden() {
        let stranger = domain::Thread {
            id: "s1".into(),
            last: "Hello".into(),
            ..Default::default()
        };
        assert!(is_stranger_thread(&stranger));

        assert!(!is_stranger_thread(&domain::Thread {
            is_friend: true,
            ..stranger.clone()
        }));
        assert!(!is_stranger_thread(&domain::Thread {
            group: true,
            ..stranger.clone()
        }));
        assert!(!is_stranger_thread(&domain::Thread {
            oa: true,
            ..stranger.clone()
        }));
        assert!(!is_stranger_thread(&domain::Thread {
            cloud: true,
            ..stranger.clone()
        }));
        assert!(!is_stranger_thread(&domain::Thread {
            pinned: true,
            ..stranger.clone()
        }));
        assert!(!is_stranger_thread(&domain::Thread {
            archived: true,
            ..stranger.clone()
        }));
        assert!(!is_stranger_thread(&domain::Thread {
            hidden: true,
            ..stranger.clone()
        }));
    }

    #[test]
    fn strangers_group_inserts_after_pinned_threads_sorted_by_timestamp() {
        let pinned_old = domain::Thread {
            id: "p1".into(),
            is_friend: true,
            pinned: true,
            last: "Pinned".into(),
            last_ts: 100,
            ..Default::default()
        };
        let friend_new = domain::Thread {
            id: "f1".into(),
            is_friend: true,
            last: "New".into(),
            last_ts: 500,
            ..Default::default()
        };
        let stranger_a = domain::Thread {
            id: "s1".into(),
            is_friend: false,
            last: "Stranger 1".into(),
            last_ts: 400,
            unread: 2,
            ..Default::default()
        };
        let stranger_b = domain::Thread {
            id: "s2".into(),
            is_friend: false,
            last: "Stranger 2".into(),
            last_ts: 250,
            unread: 1,
            ..Default::default()
        };
        let friend_old = domain::Thread {
            id: "f2".into(),
            is_friend: true,
            last: "Old".into(),
            last_ts: 200,
            ..Default::default()
        };

        let pool = vec![
            pinned_old.clone(),
            friend_new.clone(),
            stranger_a.clone(),
            stranger_b.clone(),
            friend_old.clone(),
        ];

        let entries = build_sidebar_entries(&pool, SidebarFilterOpts::default());
        assert_eq!(entries.len(), 4);
        assert_eq!(
            entries[0],
            SidebarEntry::Thread(Box::new(pinned_old.clone()))
        );
        assert_eq!(
            entries[1],
            SidebarEntry::Thread(Box::new(friend_new.clone()))
        );
        assert_eq!(
            entries[2],
            SidebarEntry::StrangersGroup {
                count: 2,
                unread: 3,
                last_ts: 400,
                pinned: false,
            }
        );
        assert_eq!(
            entries[3],
            SidebarEntry::Thread(Box::new(friend_old.clone()))
        );

        let pinned_stranger_entries = build_sidebar_entries(
            &pool,
            SidebarFilterOpts {
                pin_strangers_group: true,
                ..Default::default()
            },
        );
        assert_eq!(
            pinned_stranger_entries[0],
            SidebarEntry::StrangersGroup {
                count: 2,
                unread: 3,
                last_ts: 400,
                pinned: true,
            }
        );

        let unsorted_pool = vec![
            pinned_old.clone(),
            stranger_b.clone(),
            friend_new.clone(),
            stranger_a.clone(),
        ];
        let stranger_only = build_sidebar_entries(
            &unsorted_pool,
            SidebarFilterOpts {
                stranger_mode: true,
                ..Default::default()
            },
        );
        assert_eq!(
            stranger_only,
            vec![
                SidebarEntry::Thread(Box::new(stranger_a.clone())),
                SidebarEntry::Thread(Box::new(stranger_b.clone())),
            ]
        );

        let newest_stranger = domain::Thread {
            id: "s3".into(),
            is_friend: false,
            last: "Newest".into(),
            last_ts: 999,
            unread: 1,
            ..Default::default()
        };
        let top_entries = build_sidebar_entries(
            &[pinned_old.clone(), friend_new.clone(), newest_stranger],
            SidebarFilterOpts::default(),
        );
        assert_eq!(top_entries.len(), 3);
        assert_eq!(top_entries[0], SidebarEntry::Thread(Box::new(pinned_old)));
        assert_eq!(
            top_entries[1],
            SidebarEntry::StrangersGroup {
                count: 1,
                unread: 1,
                last_ts: 999,
                pinned: false,
            }
        );
        assert_eq!(top_entries[2], SidebarEntry::Thread(Box::new(friend_new)));

        let unread_entries = build_sidebar_entries(
            &pool,
            SidebarFilterOpts {
                only_unread: true,
                ..Default::default()
            },
        );
        assert_eq!(
            unread_entries,
            vec![
                SidebarEntry::Thread(Box::new(stranger_a)),
                SidebarEntry::Thread(Box::new(stranger_b)),
            ]
        );

        let grp_thread = domain::Thread {
            id: "g1".into(),
            group: true,
            last: "Hello group".into(),
            last_ts: 500,
            label_ids: vec![2],
            ..Default::default()
        };
        let dm_thread = domain::Thread {
            id: "u1".into(),
            is_friend: true,
            last: "Hi".into(),
            last_ts: 600,
            label_ids: vec![1],
            ..Default::default()
        };
        let grp_only = build_sidebar_entries(
            &[dm_thread.clone(), grp_thread.clone()],
            SidebarFilterOpts {
                only_groups: true,
                ..Default::default()
            },
        );
        assert_eq!(
            grp_only,
            vec![SidebarEntry::Thread(Box::new(grp_thread.clone()))]
        );
        let label_only = build_sidebar_entries(
            &[dm_thread, grp_thread.clone()],
            SidebarFilterOpts {
                active_label: Some(2),
                ..Default::default()
            },
        );
        assert_eq!(label_only, vec![SidebarEntry::Thread(Box::new(grp_thread))]);
    }

    #[test]
    fn only_pinned_filter_includes_pinned_and_cloud_and_bypasses_other_tab() {
        let pinned_dm = domain::Thread {
            id: "u1".into(),
            is_friend: true,
            pinned: true,
            last_ts: 400,
            ..Default::default()
        };
        let pinned_other_stranger = domain::Thread {
            id: "s1".into(),
            is_friend: false,
            pinned: true,
            last_ts: 300,
            ..Default::default()
        };
        let cloud = domain::Thread {
            id: "cloud".into(),
            cloud: true,
            pinned: false,
            last_ts: 200,
            ..Default::default()
        };
        let unpinned = domain::Thread {
            id: "u2".into(),
            is_friend: true,
            pinned: false,
            last_ts: 500,
            ..Default::default()
        };
        let pool = vec![
            unpinned,
            pinned_dm.clone(),
            pinned_other_stranger.clone(),
            cloud.clone(),
        ];
        let entries = build_sidebar_entries(
            &pool,
            SidebarFilterOpts {
                only_pinned: true,
                ..Default::default()
            },
        );
        assert_eq!(
            entries,
            vec![
                SidebarEntry::Thread(Box::new(pinned_dm)),
                SidebarEntry::Thread(Box::new(pinned_other_stranger)),
                SidebarEntry::Thread(Box::new(cloud)),
            ]
        );
    }

    #[test]
    fn preview_placeholders_resolve_expected_icon_kind() {
        assert_eq!(preview_parts("[Sticker]"), Some(("sticker", "Sticker")));
        assert_eq!(preview_parts("[Ảnh]"), Some(("image", "Ảnh")));
        assert_eq!(preview_parts(" [GIF] "), Some(("image", "GIF")));
        assert_eq!(preview_parts("[Tệp]"), Some(("file", "Tệp")));
        assert_eq!(
            preview_parts("[Tin nhắn thoại]"),
            Some(("mic", "Tin nhắn thoại"))
        );
        assert_eq!(preview_parts("Hello"), None);
        assert_eq!(preview_parts(""), None);
    }

    #[test]
    fn muted_strangers_do_not_add_to_stranger_unread_count() {
        let s_muted = domain::Thread {
            id: "sm1".into(),
            is_friend: false,
            last: "Hi".into(),
            last_ts: 200,
            unread: 4,
            muted: true,
            ..Default::default()
        };
        let s_normal = domain::Thread {
            id: "sn1".into(),
            is_friend: false,
            last: "Yo".into(),
            last_ts: 100,
            unread: 2,
            muted: false,
            ..Default::default()
        };

        let entries = build_sidebar_entries(&[s_muted, s_normal], SidebarFilterOpts::default());
        assert!(matches!(
            entries[0],
            SidebarEntry::StrangersGroup {
                count: 2,
                unread: 2,
                last_ts: 200,
                pinned: false,
            }
        ));
    }

    #[test]
    fn pin_format_validation_strict_four_digits() {
        assert!(is_four_digit_pin("1234"));
        assert!(is_four_digit_pin("0000"));
        assert!(!is_four_digit_pin("123"));
        assert!(!is_four_digit_pin("12345"));
        assert!(!is_four_digit_pin("12a4"));
    }
}
