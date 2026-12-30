//! Scoped GPUI entity store for friends, friend requests, and notifications.

use std::collections::{HashMap, HashSet};

use gpui::EventEmitter;
use zalo_domain::model as domain;

use super::types::AppEvent;

pub const NOTIFS_READ_IDS_CAP: usize = 2048;

#[derive(Debug, Default)]
pub struct SocialStore {
    pub friends: Vec<domain::FriendItem>,
    pub aliases: HashMap<String, String>,
    pub friends_loading: bool,
    pub incoming_reqs: Vec<domain::FriendRequest>,
    pub sent_reqs: Vec<domain::FriendRequest>,
    pub reqs_loading: bool,
    pub blocked_users: Vec<domain::FriendItem>,
    pub blocked_loading: bool,
    pub notifications: Vec<domain::NotificationItem>,
    pub notifs_loading: bool,
    pub notifs_seen_ts: i64,
    pub notifs_read_ids: HashSet<String>,
    pub notifs_state_loaded: bool,
    pub friends_silent_inflight: bool,
    pub friends_silent_last_at: Option<std::time::Instant>,
}

impl EventEmitter<AppEvent> for SocialStore {}

impl SocialStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn alias_of(&self, uid: &str) -> Option<&str> {
        self.aliases
            .get(uid.trim())
            .map(String::as_str)
            .filter(|s| !s.trim().is_empty())
    }

    pub fn sync_aliases(&mut self, next: HashMap<String, String>) -> bool {
        if self.aliases == next {
            return false;
        }
        self.aliases = next;
        true
    }

    pub fn insert_notif_read_id(&mut self, id: String) -> bool {
        if id.is_empty() || self.notifs_read_ids.contains(&id) {
            return false;
        }
        if self.notifs_read_ids.len() >= NOTIFS_READ_IDS_CAP {
            let live_ids: HashSet<String> =
                self.notifications.iter().map(|n| n.id.clone()).collect();
            self.notifs_read_ids.retain(|k| live_ids.contains(k));
            if self.notifs_read_ids.len() >= NOTIFS_READ_IDS_CAP {
                self.notifs_read_ids.clear();
            }
        }
        self.notifs_read_ids.insert(id)
    }

    pub fn extend_notif_read_ids<I: IntoIterator<Item = String>>(&mut self, ids: I) {
        for id in ids {
            let _ = self.insert_notif_read_id(id);
        }
    }

    /// Single source of truth for whether a notification is unseen.
    pub fn is_notif_unread(
        &self,
        n: &domain::NotificationItem,
        threads: &[domain::Thread],
    ) -> bool {
        if self.notifs_read_ids.contains(&n.id) {
            return false;
        }
        if !n.thread_id.is_empty() && threads.iter().any(|t| t.id == n.thread_id && t.hidden) {
            return false;
        }
        if n.kind == "unread" {
            let still_unread = threads
                .iter()
                .find(|t| t.id == n.thread_id)
                .is_some_and(|t| t.unread > 0 && !t.hidden);
            if !still_unread {
                return false;
            }
            return self.notifs_seen_ts == 0 || n.ts > self.notifs_seen_ts;
        }
        if self.notifs_seen_ts > 0 {
            n.ts > self.notifs_seen_ts
        } else {
            n.kind == "friend_req" || n.missed || n.kind == "missed_call"
        }
    }

    pub fn unread_notifications_count(&self, threads: &[domain::Thread]) -> usize {
        self.notifications
            .iter()
            .filter(|n| self.is_notif_unread(n, threads))
            .count()
    }

    /// Purge any cached notifications associated with a newly hidden thread.
    pub fn purge_thread_notifications(&mut self, tid: &str) -> bool {
        if tid.is_empty() {
            return false;
        }
        let before = self.notifications.len();
        self.notifications.retain(|n| n.thread_id != tid);
        self.notifications.len() != before
    }

    pub(crate) fn clamp_notifs_seen_ts(&mut self, now_ms: i64) {
        if now_ms > 0 && self.notifs_seen_ts > now_ms {
            self.notifs_seen_ts = now_ms;
        }
    }

    pub(crate) fn mark_all_notifs_read(&mut self) -> (i64, HashSet<String>) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let max_clamped_ts = self
            .notifications
            .iter()
            .map(|n| n.ts)
            .filter(|&ts| now_ms <= 0 || ts <= now_ms)
            .max()
            .unwrap_or(0);
        self.notifs_seen_ts = now_ms.max(max_clamped_ts);
        let ids: Vec<String> = self
            .notifications
            .iter()
            .filter(|n| n.kind != "unread")
            .map(|n| n.id.clone())
            .collect();
        self.extend_notif_read_ids(ids);
        self.notifs_state_loaded = true;
        (self.notifs_seen_ts, self.notifs_read_ids.clone())
    }

    pub(crate) fn mark_notif_read(&mut self, notif_id: &str) -> Option<(i64, HashSet<String>)> {
        if notif_id.is_empty() {
            return None;
        }
        if self.insert_notif_read_id(notif_id.to_string()) {
            Some((self.notifs_seen_ts, self.notifs_read_ids.clone()))
        } else {
            None
        }
    }

    pub(crate) fn mark_thread_notifs_read(&mut self, tid: &str) -> Option<(i64, HashSet<String>)> {
        if tid.is_empty() {
            return None;
        }
        let ids: Vec<String> = self
            .notifications
            .iter()
            .filter(|n| n.thread_id == tid && n.kind != "unread")
            .map(|n| n.id.clone())
            .collect();
        let mut changed = false;
        for id in ids {
            if self.insert_notif_read_id(id) {
                changed = true;
            }
        }
        if changed {
            Some((self.notifs_seen_ts, self.notifs_read_ids.clone()))
        } else {
            None
        }
    }

    pub fn reset(&mut self) {
        self.friends.clear();
        self.aliases.clear();
        self.friends_loading = false;
        self.incoming_reqs.clear();
        self.sent_reqs.clear();
        self.reqs_loading = false;
        self.blocked_users.clear();
        self.blocked_loading = false;
        self.notifications.clear();
        self.notifs_loading = false;
        self.notifs_seen_ts = 0;
        self.notifs_read_ids.clear();
        self.notifs_state_loaded = false;
        self.friends_silent_inflight = false;
        self.friends_silent_last_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_thread_notifications_are_excluded_from_unread_and_purgeable() {
        let mut s = SocialStore {
            notifications: vec![
                domain::NotificationItem {
                    id: "n-hidden".into(),
                    kind: "unread".into(),
                    thread_id: "t-hidden".into(),
                    ts: 1000,
                    ..Default::default()
                },
                domain::NotificationItem {
                    id: "n-hidden-call".into(),
                    kind: "missed_call".into(),
                    thread_id: "t-hidden".into(),
                    missed: true,
                    ts: 1001,
                    ..Default::default()
                },
                domain::NotificationItem {
                    id: "n-visible".into(),
                    kind: "unread".into(),
                    thread_id: "t-vis".into(),
                    ts: 1002,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let threads = vec![
            domain::Thread {
                id: "t-hidden".into(),
                hidden: true,
                unread: 4,
                ..Default::default()
            },
            domain::Thread {
                id: "t-vis".into(),
                hidden: false,
                unread: 2,
                ..Default::default()
            },
        ];
        assert_eq!(s.unread_notifications_count(&threads), 1);
        assert!(s.purge_thread_notifications("t-hidden"));
        assert_eq!(s.notifications.len(), 1);
        assert_eq!(s.notifications[0].id, "n-visible");
    }

    #[test]
    fn clamp_notifs_seen_ts_caps_future_timestamps() {
        let mut s = SocialStore {
            notifs_seen_ts: i64::MAX / 2,
            ..Default::default()
        };
        s.clamp_notifs_seen_ts(1_700_000_000_000);
        assert_eq!(s.notifs_seen_ts, 1_700_000_000_000);
    }

    #[test]
    fn reset_clears_blocked_users_and_loading_flag() {
        let mut s = SocialStore {
            blocked_users: vec![domain::FriendItem {
                uid: "u-blk".into(),
                name: "Blocked".into(),
                ..Default::default()
            }],
            blocked_loading: true,
            ..Default::default()
        };
        s.reset();
        assert!(s.blocked_users.is_empty());
        assert!(!s.blocked_loading);
    }
}
