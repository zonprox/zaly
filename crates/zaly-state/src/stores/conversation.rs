//! Scoped GPUI entity store for conversations, sidebar search/filters, labels, and sync progress.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use gpui::EventEmitter;
use zalo_domain::model as domain;

use super::types::{AppEvent, SyncProgress};

#[inline]
fn looks_like_global_id(id: &str) -> bool {
    id.len() == 32
        && id
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

#[derive(Debug)]
pub struct ConversationStore {
    pub threads: Vec<domain::Thread>,
    pub active: Option<String>,
    pub loading_threads: bool,
    pub threads_refresh_pending: bool,
    pub cloud_open_busy: bool,
    pub search: String,
    pub search_open: bool,
    pub search_scope: usize,
    pub search_msg_filter: Option<&'static str>,
    pub recent_searches: Vec<String>,
    pub only_unread: bool,
    pub only_groups: bool,
    pub only_pinned: bool,
    pub stranger_filter: bool,
    pub label_filter: Option<i64>,
    pub conv_labels: Vec<domain::ConvLabel>,
    pub unlocked_hidden: HashSet<String>,
    pub pin_check_query: String,
    pub pin_check_gen: u64,
    pub pin_matched_tids: HashSet<String>,
    pub pin_verify_busy: bool,
    pub hidden_pin_failed_attempts: u8,
    pub hidden_pin_locked_until: Option<Instant>,
    pub global_msg_search_hits: Vec<(String, domain::Message)>,
    pub global_msg_search_limit: usize,
    pub global_search_seq: u64,
    pub global_search_loading: bool,
    pub sync_msg: String,
    pub sync_progress: SyncProgress,
    pub last_sync_reload: (Option<u64>, Instant),
}

impl Default for ConversationStore {
    fn default() -> Self {
        Self::new(Vec::new())
    }
}

impl EventEmitter<AppEvent> for ConversationStore {}

impl ConversationStore {
    pub fn new(conv_labels: Vec<domain::ConvLabel>) -> Self {
        Self {
            threads: Vec::new(),
            active: None,
            loading_threads: false,
            threads_refresh_pending: false,
            cloud_open_busy: false,
            search: String::new(),
            search_open: false,
            search_scope: 0,
            search_msg_filter: None,
            recent_searches: Vec::new(),
            only_unread: false,
            only_groups: false,
            only_pinned: false,
            stranger_filter: false,
            label_filter: None,
            conv_labels,
            unlocked_hidden: HashSet::new(),
            pin_check_query: String::new(),
            pin_check_gen: 0,
            pin_matched_tids: HashSet::new(),
            pin_verify_busy: false,
            hidden_pin_failed_attempts: 0,
            hidden_pin_locked_until: None,
            global_msg_search_hits: Vec::new(),
            global_msg_search_limit: 20,
            global_search_seq: 0,
            global_search_loading: false,
            sync_msg: String::new(),
            sync_progress: SyncProgress::default(),
            last_sync_reload: (None, Instant::now() - Duration::from_secs(20)),
        }
    }

    pub fn active_thread(&self) -> Option<&domain::Thread> {
        let tid = self.active.as_deref()?;
        self.threads.iter().find(|t| t.id == tid)
    }

    /// Return `true` when `tid` is non-hidden or has been explicitly unlocked in this session.
    pub fn is_thread_unlocked(&self, tid: &str) -> bool {
        if tid.trim().is_empty() {
            return true;
        }
        let is_hidden = self.threads.iter().any(|t| t.id == tid && t.hidden);
        !is_hidden || self.unlocked_hidden.contains(tid)
    }

    /// Remaining hidden-PIN verification lockout cooldown in whole seconds, or `0`.
    pub fn hidden_pin_cooldown_remaining_secs(&self, now: Instant) -> u64 {
        match self.hidden_pin_locked_until {
            Some(until) if until > now => {
                let ms = until.saturating_duration_since(now).as_millis() as u64;
                (ms.saturating_add(999) / 1000).max(1)
            }
            _ => 0,
        }
    }

    pub fn record_hidden_pin_failure(&mut self, now: Instant) -> u64 {
        self.hidden_pin_failed_attempts = self.hidden_pin_failed_attempts.saturating_add(1);
        if self.hidden_pin_failed_attempts >= 5 {
            let over = (self.hidden_pin_failed_attempts - 5).min(4) as u32;
            let secs = 30u64.saturating_mul(1u64 << over).min(300);
            self.hidden_pin_locked_until = Some(now + Duration::from_secs(secs));
            secs
        } else {
            0
        }
    }

    pub fn clear_hidden_pin_lockout(&mut self) {
        self.hidden_pin_failed_attempts = 0;
        self.hidden_pin_locked_until = None;
    }

    pub fn unread_total(&self) -> i64 {
        self.threads
            .iter()
            .filter(|t| !t.muted && !t.hidden)
            .map(|t| t.unread.max(0))
            .sum()
    }

    pub fn has_hidden_unread(&self) -> bool {
        self.threads.iter().any(|t| t.hidden && t.unread > 0)
    }

    pub fn hidden_pin_count(&self) -> usize {
        self.threads
            .iter()
            .filter(|t| t.hidden && t.pin_protected)
            .count()
    }

    pub(crate) fn resolve_cloud_id(&self, engine: &zalo_engine::ZaloEngine) -> Option<String> {
        if let Some(id) = engine
            .context()
            .send2me_id()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != "0")
        {
            return Some(id);
        }
        self.threads
            .iter()
            .filter(|t| {
                let id = t.id.trim();
                t.cloud && !id.is_empty() && id != "0"
            })
            .max_by_key(|t| (!looks_like_global_id(t.id.trim()), t.last_ts))
            .map(|t| t.id.trim().to_string())
    }

    /// Ensure the resolved My Documents thread is represented in `threads` with `cloud = true`
    /// so header, sidebar, and info panel immediately recognize it while preserving Zalo's name.
    pub fn ensure_cloud_thread_present(&mut self, tid: &str) {
        let tid = tid.trim();
        if tid.is_empty() || tid == "0" {
            return;
        }
        if let Some(existing) = self.threads.iter_mut().find(|t| t.id == tid) {
            existing.cloud = true;
            existing.oa = false;
            existing.is_friend = false;
            existing.name = domain::resolve_cloud_display_name(&existing.name, tid);
            return;
        }
        self.threads.push(domain::Thread {
            id: tid.to_string(),
            name: domain::DEFAULT_MY_DOCUMENTS_NAME.to_string(),
            cloud: true,
            ..Default::default()
        });
    }

    pub fn clear_unread(&mut self, tid: &str) -> bool {
        let mut changed = false;
        for th in self.threads.iter_mut() {
            if th.id == tid && (th.unread > 0 || th.unread_mention || th.last_reaction.is_some()) {
                th.unread = 0;
                th.unread_mention = false;
                th.last_reaction = None;
                changed = true;
            }
        }
        changed
    }

    /// Clear unread counters across all visible (non-locked-hidden) conversations and return the
    /// affected thread IDs for server-side read synchronization.
    pub fn clear_all_visible_unread(&mut self) -> Vec<String> {
        let unlocked = &self.unlocked_hidden;
        let mut cleared = Vec::new();
        for th in self.threads.iter_mut() {
            if th.hidden && !unlocked.contains(&th.id) {
                continue;
            }
            if th.unread > 0 || th.unread_mention || th.last_reaction.is_some() {
                th.unread = 0;
                th.unread_mention = false;
                th.last_reaction = None;
                cleared.push(th.id.clone());
            }
        }
        cleared
    }

    pub fn set_only_pinned(&mut self, only_pinned: bool) {
        self.only_pinned = only_pinned;
    }

    pub fn toggle_only_pinned(&mut self) -> bool {
        self.only_pinned = !self.only_pinned;
        self.only_pinned
    }

    pub fn reset_last_sync_reload(&mut self) {
        self.last_sync_reload = (None, Instant::now());
    }

    pub fn reset(&mut self) {
        self.pin_check_gen = self.pin_check_gen.wrapping_add(1);
        self.pin_check_query.clear();
        self.pin_matched_tids.clear();
        self.pin_verify_busy = false;
        self.clear_hidden_pin_lockout();
        self.threads.clear();
        self.active = None;
        self.loading_threads = false;
        self.threads_refresh_pending = false;
        self.cloud_open_busy = false;
        self.search.clear();
        self.search_open = false;
        self.search_scope = 0;
        self.search_msg_filter = None;
        self.recent_searches.clear();
        self.only_unread = false;
        self.only_groups = false;
        self.only_pinned = false;
        self.stranger_filter = false;
        self.label_filter = None;
        self.conv_labels.clear();
        self.unlocked_hidden.clear();
        self.global_msg_search_hits.clear();
        self.global_msg_search_limit = 20;
        self.global_search_seq = self.global_search_seq.wrapping_add(1);
        self.global_search_loading = false;
        self.sync_msg.clear();
        self.sync_progress = SyncProgress::default();
        self.reset_last_sync_reload();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unread_total_ignores_muted_and_hidden_threads() {
        let mut store = ConversationStore {
            threads: vec![
                domain::Thread {
                    id: "1".into(),
                    unread: 3,
                    ..Default::default()
                },
                domain::Thread {
                    id: "2".into(),
                    unread: 5,
                    muted: true,
                    ..Default::default()
                },
                domain::Thread {
                    id: "3".into(),
                    unread: 7,
                    hidden: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert_eq!(store.unread_total(), 3);
        assert!(store.has_hidden_unread());
        assert!(store.clear_unread("1"));
        assert_eq!(store.unread_total(), 0);
    }

    #[test]
    fn reset_clears_threads_filters_and_bumps_pin_check_gen() {
        let mut store = ConversationStore::default();
        store.threads.push(domain::Thread {
            id: "t1".into(),
            ..Default::default()
        });
        store.active = Some("t1".into());
        store.search = "abc".into();
        store.only_unread = true;
        store.only_groups = true;
        assert!(store.toggle_only_pinned());
        assert!(store.only_pinned);
        store.set_only_pinned(false);
        assert!(!store.only_pinned);
        store.set_only_pinned(true);
        store.unlocked_hidden.insert("t1".into());
        let old_gen = store.pin_check_gen;

        store.reset();
        assert!(store.threads.is_empty());
        assert!(store.active.is_none());
        assert!(store.search.is_empty());
        assert!(!store.only_unread);
        assert!(!store.only_groups);
        assert!(!store.only_pinned);
        assert!(store.unlocked_hidden.is_empty());
        assert!(!store.cloud_open_busy);
        assert_eq!(store.pin_check_gen, old_gen + 1);
    }

    #[test]
    fn ensure_cloud_thread_present_inserts_or_upgrades_existing_row() {
        let mut store = ConversationStore::default();
        store.ensure_cloud_thread_present("4511173271240897382");
        assert_eq!(store.threads.len(), 1);
        assert!(store.threads[0].cloud);
        assert_eq!(store.threads[0].name, domain::DEFAULT_MY_DOCUMENTS_NAME);

        store.threads.push(domain::Thread {
            id: "777666555".into(),
            name: "777666555".into(),
            oa: true,
            is_friend: true,
            last: "note".into(),
            last_ts: 42_000,
            ..Default::default()
        });
        store.ensure_cloud_thread_present("777666555");
        let upgraded = store
            .threads
            .iter()
            .find(|t| t.id == "777666555")
            .expect("upgraded cloud row");
        assert!(upgraded.cloud);
        assert!(!upgraded.oa);
        assert!(!upgraded.is_friend);
        assert_eq!(upgraded.name, domain::DEFAULT_MY_DOCUMENTS_NAME);
        assert_eq!(upgraded.last, "note");
        assert_eq!(upgraded.last_ts, 42_000);
    }
}
