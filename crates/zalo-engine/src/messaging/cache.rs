//! Instance-owned message, media, thread-aux, and label caches for `MessagingService`.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use zalo_domain::model::conversation::{ConvLabel, LabelState};
use zalo_domain::model::media::MediaArchive;
use zalo_domain::model::message::Message;

use crate::wire_mappers::thread::default_label_palette;

pub const INITIAL_HISTORY_LIMIT: u32 = 35;
pub const OLDER_PAGE_LIMIT: i64 = 35;
pub const THREAD_MSG_CACHE_MAX_LEN: usize = INITIAL_HISTORY_LIMIT as usize + 10;

/// Cached auxiliary thread snapshot so transient auxiliary API failures do not cause
/// sidebar pins/labels/tabs to flicker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct AuxThreadSnapshot {
    pub(crate) me_uid: String,
    pub(crate) pin_ids: Vec<String>,
    pub(crate) hidden_ids: Vec<String>,
    pub(crate) archived_ids: Vec<String>,
    pub(crate) pin_tab_by_id: HashMap<String, u8>,
}

impl AuxThreadSnapshot {
    pub(crate) fn clear(&mut self) {
        self.me_uid.clear();
        self.pin_ids.clear();
        self.hidden_ids.clear();
        self.archived_ids.clear();
        self.pin_tab_by_id.clear();
    }

    pub(crate) fn reset_for_uid(&mut self, uid: &str) {
        if self.me_uid != uid {
            self.clear();
            self.me_uid = uid.to_string();
        }
    }
}

/// All instance-owned in-memory caches for threads, messages, media archives, and labels.
#[derive(Debug)]
pub struct MessagingCaches {
    pub(crate) thread_msg_cache: Mutex<HashMap<String, Vec<Message>>>,
    pub(crate) older_page_cache: Mutex<HashMap<(String, i64), Vec<Message>>>,
    pub(crate) thread_media_cache: Mutex<HashMap<String, MediaArchive>>,
    pub(crate) aux_thread_cache: Mutex<AuxThreadSnapshot>,
    pub(crate) pin_mutation_gen: AtomicU64,
    pub(crate) labels_cache: Mutex<LabelState>,
    pub(crate) labels_owner_uid: Mutex<String>,
    pub(crate) hydrated_rich_threads: Mutex<HashSet<String>>,
    pub(crate) prewarmed_threads: Mutex<HashSet<String>>,
    pub(crate) recent_emoji_cache: Mutex<Option<Vec<String>>>,
}

impl Default for MessagingCaches {
    fn default() -> Self {
        Self::new()
    }
}

impl MessagingCaches {
    pub fn new() -> Self {
        Self {
            thread_msg_cache: Mutex::new(HashMap::new()),
            older_page_cache: Mutex::new(HashMap::new()),
            thread_media_cache: Mutex::new(HashMap::new()),
            aux_thread_cache: Mutex::new(AuxThreadSnapshot::default()),
            pin_mutation_gen: AtomicU64::new(0),
            labels_cache: Mutex::new(LabelState {
                version: 0,
                labels: default_label_palette(),
            }),
            labels_owner_uid: Mutex::new(String::new()),
            hydrated_rich_threads: Mutex::new(HashSet::new()),
            prewarmed_threads: Mutex::new(HashSet::new()),
            recent_emoji_cache: Mutex::new(None),
        }
    }

    pub fn update_thread_msg_cache(&self, tid: &str, msgs: &[Message]) {
        if tid.is_empty() {
            return;
        }
        if msgs.is_empty() {
            // Never pin an empty slice into the cache before initial sync finishes flushing.
            if let Ok(mut map) = self.thread_msg_cache.lock() {
                map.remove(tid);
            }
            return;
        }
        let start = msgs.len().saturating_sub(THREAD_MSG_CACHE_MAX_LEN);
        let tail = &msgs[start..];
        if let Ok(mut map) = self.thread_msg_cache.lock() {
            if map.len() >= 16 && !map.contains_key(tid) {
                map.clear();
            }
            map.insert(tid.to_string(), tail.to_vec());
        }
    }

    pub fn get_thread_msg_cache(&self, tid: &str) -> Option<Vec<Message>> {
        self.thread_msg_cache
            .lock()
            .ok()
            .and_then(|map| map.get(tid).cloned())
    }

    pub fn get_older_page_cache(&self, tid: &str, before_ts: i64) -> Option<Vec<Message>> {
        self.older_page_cache
            .lock()
            .ok()
            .and_then(|map| map.get(&(tid.to_string(), before_ts)).cloned())
    }

    pub fn put_older_page_cache(&self, tid: &str, before_ts: i64, msgs: Vec<Message>) {
        if let Ok(mut map) = self.older_page_cache.lock() {
            if map.len() >= 16 {
                map.clear();
            }
            map.insert((tid.to_string(), before_ts), msgs);
        }
    }

    pub fn media_cached(&self, tid: &str) -> Option<MediaArchive> {
        self.thread_media_cache
            .lock()
            .ok()
            .and_then(|map| map.get(tid).cloned())
    }

    pub fn put_media_cache(&self, tid: &str, media: MediaArchive) {
        if let Ok(mut map) = self.thread_media_cache.lock() {
            if map.len() >= 64 && !map.contains_key(tid) {
                map.clear();
            }
            map.insert(tid.to_string(), media);
        }
    }

    pub fn invalidate_thread_msg_cache(&self, tid: &str) {
        if let Ok(mut map) = self.thread_msg_cache.lock() {
            map.remove(tid);
        }
        if let Ok(mut map) = self.older_page_cache.lock() {
            map.retain(|(t, _), _| t != tid);
        }
        if let Ok(mut map) = self.thread_media_cache.lock() {
            map.remove(tid);
        }
    }

    /// Clear message and media caches while preserving avatar/emoji/sticker caches.
    pub fn invalidate_all_msg_caches(&self) {
        if let Ok(mut map) = self.thread_msg_cache.lock() {
            map.clear();
        }
        if let Ok(mut map) = self.older_page_cache.lock() {
            map.clear();
        }
        if let Ok(mut map) = self.thread_media_cache.lock() {
            map.clear();
        }
    }

    pub fn labels_for_uid(&self, uid: &str) -> Option<LabelState> {
        let uid = uid.trim();
        if uid.is_empty() {
            return None;
        }
        let owner = self.labels_owner_uid.lock().ok()?;
        if owner.as_str() != uid {
            return None;
        }
        drop(owner);
        self.labels_cache.lock().ok().map(|g| g.clone())
    }

    pub fn set_labels_for_uid(&self, uid: &str, state: LabelState) {
        let uid = uid.trim();
        if let Ok(mut owner) = self.labels_owner_uid.lock() {
            *owner = uid.to_string();
        }
        if let Ok(mut g) = self.labels_cache.lock() {
            *g = state;
        }
    }

    pub fn cached_labels(&self) -> Vec<ConvLabel> {
        self.labels_cache
            .lock()
            .ok()
            .map(|g| g.labels.clone())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(default_label_palette)
    }

    pub(crate) fn current_pin_mutation_gen(&self) -> u64 {
        self.pin_mutation_gen.load(Ordering::SeqCst)
    }

    pub(crate) fn bump_pin_mutation_gen(&self) -> u64 {
        self.pin_mutation_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn clear_all(&self) {
        self.invalidate_all_msg_caches();
        self.bump_pin_mutation_gen();
        if let Ok(mut g) = self.aux_thread_cache.lock() {
            g.clear();
        }
        if let Ok(mut owner) = self.labels_owner_uid.lock() {
            owner.clear();
        }
        if let Ok(mut g) = self.labels_cache.lock() {
            *g = LabelState {
                version: 0,
                labels: default_label_palette(),
            };
        }
        if let Ok(mut g) = self.hydrated_rich_threads.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.prewarmed_threads.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.recent_emoji_cache.lock() {
            *g = None;
        }
    }
}
