//! Scoped GPUI entity store for the conversation Info panel, group metadata, pins, reminders, todos, and person card cache.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::EventEmitter;
use zalo_domain::model as domain;

use super::types::AppEvent;

pub const GROUP_INFO_CACHE_CAP: usize = 64;
pub const PERSON_CACHE_CAP: usize = 256;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CachedPersonExtra {
    pub detail: Option<domain::UserProfileDetail>,
    pub shared_photos: Vec<domain::MediaPhoto>,
    pub related_gids: Vec<String>,
}

#[derive(Debug)]
pub struct InfoStore {
    pub show_info: bool,
    pub info_tab: usize,
    pub media: domain::MediaArchive,
    pub group_info: domain::GroupInfo,
    pub group_member_index: Arc<domain::GroupMemberIndex>,
    pub group_info_cache: HashMap<String, domain::GroupInfo>,
    pub group_name_draft: String,
    pub pinned: Vec<domain::PinnedItem>,
    pub pinned_hidden: bool,
    pub pinned_index: usize,
    pub reminders: Vec<domain::Reminder>,
    pub reminder_title: String,
    pub reminder_delay_mins: i64,
    pub todos: Vec<domain::TodoItem>,
    pub todo_draft: String,
    pub todo_loading: bool,
    pub alias: String,

    // Person card cache moved out of `ui/info.rs` global static:
    pub person_cache: HashMap<String, CachedPersonExtra>,
    pub person_inflight: HashSet<String>,

    // Singleflight & debounce tracking for info-panel refreshes:
    pub info_loading: bool,
    pub info_last_tid: String,
    pub info_last_at: Option<std::time::Instant>,
}

impl Default for InfoStore {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<AppEvent> for InfoStore {}

impl InfoStore {
    pub fn new() -> Self {
        Self {
            show_info: false,
            info_tab: 0,
            media: domain::MediaArchive::default(),
            group_info: domain::GroupInfo::default(),
            group_member_index: Arc::default(),
            group_info_cache: HashMap::new(),
            group_name_draft: String::new(),
            pinned: Vec::new(),
            pinned_hidden: false,
            pinned_index: 0,
            reminders: Vec::new(),
            reminder_title: String::new(),
            reminder_delay_mins: 15,
            todos: Vec::new(),
            todo_draft: String::new(),
            todo_loading: false,
            alias: String::new(),
            person_cache: HashMap::new(),
            person_inflight: HashSet::new(),
            info_loading: false,
            info_last_tid: String::new(),
            info_last_at: None,
        }
    }

    /// Update `group_info` in sync with `Arc<GroupMemberIndex>` for `O(1)` lookup during 120Hz rendering.
    pub fn set_group_info(&mut self, info: domain::GroupInfo) {
        self.group_member_index = Arc::new(domain::GroupMemberIndex::from_members(&info.members));
        self.group_info = info;
    }

    /// Insert `GroupInfo` into `group_info_cache` capped at `GROUP_INFO_CACHE_CAP` (64).
    pub fn cache_group_info(
        &mut self,
        tid: String,
        info: domain::GroupInfo,
        active_id: Option<&str>,
    ) {
        if tid.is_empty() {
            return;
        }
        if !self.group_info_cache.contains_key(&tid)
            && self.group_info_cache.len() >= GROUP_INFO_CACHE_CAP
        {
            if let Some(evict_key) = self
                .group_info_cache
                .keys()
                .find(|k| Some(k.as_str()) != active_id)
                .cloned()
            {
                self.group_info_cache.remove(&evict_key);
            } else {
                self.group_info_cache.clear();
            }
        }
        self.group_info_cache.insert(tid, info);
    }

    pub fn cache_person_extra(&mut self, uid: String, extra: CachedPersonExtra) {
        if uid.is_empty() {
            return;
        }
        if !self.person_cache.contains_key(&uid)
            && self.person_cache.len() >= PERSON_CACHE_CAP
            && let Some(evict) = self.person_cache.keys().next().cloned()
        {
            self.person_cache.remove(&evict);
        }
        self.person_cache.insert(uid, extra);
    }

    /// Invalidate cached `GroupInfo` for `group_id` and clear any info refresh cooldown
    /// if `group_id` was the last fetched thread.
    pub fn invalidate_group_info(&mut self, group_id: &str) -> bool {
        let gid = group_id.trim();
        if gid.is_empty() {
            return false;
        }
        let mut changed = self.group_info_cache.remove(gid).is_some();
        if self.info_last_tid == gid && self.info_last_at.take().is_some() {
            changed = true;
        }
        changed
    }

    pub fn clear_person_cache(&mut self) {
        self.person_cache.clear();
        self.person_inflight.clear();
    }

    pub fn reset(&mut self) {
        self.show_info = false;
        self.info_tab = 0;
        self.media = domain::MediaArchive::default();
        self.group_info_cache.clear();
        self.set_group_info(domain::GroupInfo::default());
        self.group_name_draft.clear();
        self.pinned.clear();
        self.pinned_hidden = false;
        self.pinned_index = 0;
        self.reminders.clear();
        self.reminder_title.clear();
        self.reminder_delay_mins = 15;
        self.todos.clear();
        self.todo_draft.clear();
        self.todo_loading = false;
        self.alias.clear();
        self.info_loading = false;
        self.info_last_tid.clear();
        self.info_last_at = None;
        self.clear_person_cache();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidate_group_info_clears_cache_and_resets_cooldown() {
        let mut store = InfoStore::new();
        let g = domain::GroupInfo {
            id: "g-1".into(),
            name: "Alpha".into(),
            ..Default::default()
        };
        store.cache_group_info("g-1".into(), g.clone(), Some("g-1"));
        store.set_group_info(g);
        store.info_last_tid = "g-1".into();
        store.info_last_at = Some(std::time::Instant::now());

        assert!(store.invalidate_group_info("g-1"));
        assert!(!store.group_info_cache.contains_key("g-1"));
        assert!(store.info_last_at.is_none());
        assert!(!store.invalidate_group_info(""));
    }
}
