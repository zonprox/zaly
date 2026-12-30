//! Per-account cache clearing, cooldown tracking, and reaction/event coalescing helpers.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::{EngineContext, MAX_SEEN_REACTION_ACTIONS, SessionGuard};

impl EngineContext {
    pub fn mark_reaction_action_seen(&self, action_id: &str) -> bool {
        if action_id.is_empty() {
            return true;
        }
        let Ok(mut state) = self.seen_reaction_actions.lock() else {
            return true;
        };
        if state.1.contains(action_id) {
            return false;
        }
        if state.0.len() >= MAX_SEEN_REACTION_ACTIONS
            && let Some(old) = state.0.pop_front()
        {
            state.1.remove(&old);
        }
        state.0.push_back(action_id.to_string());
        state.1.insert(action_id.to_string());
        true
    }

    pub fn clear_seen_reaction_actions(&self) {
        if let Ok(mut state) = self.seen_reaction_actions.lock() {
            state.0.clear();
            state.1.clear();
        }
    }

    /// Clear all per-account in-memory caches, call frames, cooldowns, and cookie jars.
    pub fn reset_account_caches(&self) {
        self.invalidate_friends_cache();
        if let Ok(mut m) = self.upload_waiters.lock() {
            m.clear();
        }
        if let Ok(mut m) = self.group_enrich_cool.lock() {
            m.clear();
        }
        if let Ok(mut m) = self.typing_last.lock() {
            m.clear();
        }
        if let Ok(mut m) = self.old_msg_req_last.lock() {
            m.clear();
        }
        if let Ok(mut q) = self.oa_ws_queues.lock() {
            q.clear();
        }
        if let Ok(mut m) = self.ws_queue_subs.lock() {
            m.clear();
        }
        if let Ok(mut rl) = self.friends_rate_limit_until.lock() {
            *rl = None;
        }
        if let Ok(mut m) = self.old_react_req_last.lock() {
            m.clear();
        }
        if let Ok(mut m) = self.group_hist_cool.lock() {
            m.clear();
        }
        if let Ok(mut m) = self.pending_group_gaps.lock() {
            m.clear();
        }
        if let Ok(mut g) = self.gid_migrated_key.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.oa_upgraded_key.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.alias_cache.lock() {
            g.key.clear();
            g.fetched_at = None;
            g.map.clear();
        }
        self.clock_offset_ms.store(0, Ordering::Relaxed);
        if let Ok(mut m) = self.auto_delete_ttls.lock() {
            m.clear();
        }
        if let Ok(mut m) = self.media_download_locks.lock() {
            m.clear();
        }
        if let Ok(mut w) = self.capture_worker.lock() {
            w.clear();
        }
        if let Ok(mut last) = self.friends_event_last.lock() {
            *last = None;
        }
        if let Ok(mut m) = self.pin_event_last.lock() {
            m.clear();
        }
        if let Ok(mut m) = self.group_info_invalidated_last.lock() {
            m.clear();
        }
        if let Ok(mut ws_close) = self.last_ws_close.lock() {
            *ws_close = None;
        }
        self.clear_seen_reaction_actions();
        self.board_migrated.store(false, Ordering::SeqCst);
        if let Ok(mut cl) = self.client.lock() {
            *cl = None;
        }
        self.webqr_jar.clear_cookies();
        self.msg_caches.clear_all();
        self.presence_caches.clear();
        self.image_fetch_cache.clear();
        self.sticker_caches.clear();
        self.stop_device_tests();
        self.frames.clear_prefix("");
    }

    pub fn clear_all_caches(&self) {
        self.reset_account_caches();
    }

    pub fn invalidate_friends_cache(&self) {
        if let Ok(mut c) = self.friends_raw_cache.lock() {
            *c = None;
        }
        if let Ok(mut c) = self.onlines_cache.lock() {
            *c = None;
        }
    }

    pub(crate) fn friends_event_allowed(&self, window: Duration) -> bool {
        let Ok(mut last) = self.friends_event_last.lock() else {
            return true;
        };
        let now = Instant::now();
        if last.is_some_and(|t| now.duration_since(t) < window) {
            return false;
        }
        *last = Some(now);
        true
    }

    pub(crate) fn pin_event_allowed(&self, thread_id: &str, window: Duration) -> bool {
        let Ok(mut map) = self.pin_event_last.lock() else {
            return true;
        };
        let now = Instant::now();
        if map
            .get(thread_id)
            .is_some_and(|t| now.duration_since(*t) < window)
        {
            return false;
        }
        if map.len() >= 256 && !map.contains_key(thread_id) {
            map.retain(|_, t| now.duration_since(*t) < window);
            if map.len() >= 256 {
                map.clear();
            }
        }
        map.insert(thread_id.to_string(), now);
        true
    }

    pub(crate) fn group_info_invalidation_allowed(&self, group_id: &str, window: Duration) -> bool {
        let Ok(mut map) = self.group_info_invalidated_last.lock() else {
            return true;
        };
        let now = Instant::now();
        if map
            .get(group_id)
            .is_some_and(|t| now.duration_since(*t) < window)
        {
            return false;
        }
        if map.len() >= 256 && !map.contains_key(group_id) {
            map.retain(|_, t| now.duration_since(*t) < window);
            if map.len() >= 256 {
                map.clear();
            }
        }
        map.insert(group_id.to_string(), now);
        true
    }

    pub(crate) fn set_last_ws_close(&self, diag: super::WsCloseDiagnostic) {
        if let Ok(mut g) = self.last_ws_close.lock() {
            *g = Some(diag);
        }
    }

    pub fn last_ws_close(&self) -> Option<super::WsCloseDiagnostic> {
        self.last_ws_close.lock().ok().and_then(|g| g.clone())
    }

    pub(crate) fn set_last_status(&self, val: zalo_domain::model::auth::QrState) {
        if let Ok(mut g) = self.last_status.lock() {
            *g = val;
        }
    }

    pub fn last_status(&self) -> zalo_domain::model::auth::QrState {
        self.last_status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub(crate) fn group_enrich_cooling(&self, gid: &str) -> bool {
        let Ok(m) = self.group_enrich_cool.lock() else {
            return false;
        };
        m.get(gid)
            .is_some_and(|t| t.elapsed() < Duration::from_secs(300))
    }

    pub(crate) fn mark_group_enrich(&self, gid: &str) {
        if let Ok(mut m) = self.group_enrich_cool.lock() {
            m.insert(gid.to_string(), Instant::now());
        }
    }

    pub(crate) fn group_hist_cooling(&self, gid: &str) -> bool {
        let Ok(m) = self.group_hist_cool.lock() else {
            return false;
        };
        m.get(gid)
            .is_some_and(|t| t.elapsed() < Duration::from_secs(45))
    }

    pub(crate) fn mark_group_hist(&self, gid: &str) {
        if let Ok(mut m) = self.group_hist_cool.lock() {
            m.insert(gid.to_string(), Instant::now());
        }
    }

    pub(crate) fn typing_throttled(&self, thread_id: &str) -> bool {
        let Ok(mut map) = Self::lock(&self.typing_last) else {
            return false;
        };
        let now = Instant::now();
        if let Some(last) = map.get(thread_id)
            && now.duration_since(*last) < Duration::from_secs(4)
        {
            return true;
        }
        map.insert(thread_id.to_string(), now);
        false
    }

    pub(crate) fn clear_typing(&self, thread_id: &str) {
        if let Ok(mut map) = Self::lock(&self.typing_last) {
            map.remove(thread_id);
        }
    }

    pub(crate) fn alias_cache_key(&self) -> String {
        format!(
            "{}:{}",
            self.session_gen.load(Ordering::SeqCst),
            self.current_uid().unwrap_or_default()
        )
    }

    /// Return cached user aliases (`uid -> alias`), hydrating once per session from SQLite.
    pub(crate) fn cached_aliases(&self) -> HashMap<String, String> {
        let key = self.alias_cache_key();
        if let Ok(g) = self.alias_cache.lock()
            && g.key == key
        {
            return g.map.clone();
        }
        let map: HashMap<String, String> = self
            .db
            .setting("user_aliases")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if let Ok(mut g) = self.alias_cache.lock() {
            g.key = key;
            g.fetched_at = None;
            g.map = map.clone();
        }
        map
    }

    /// Return cached aliases if remotely refreshed within `ttl` for the active session.
    pub(crate) fn fresh_aliases(&self, ttl: Duration) -> Option<HashMap<String, String>> {
        let key = self.alias_cache_key();
        let g = self.alias_cache.lock().ok()?;
        if g.key == key && g.fetched_at.is_some_and(|at| at.elapsed() < ttl) {
            Some(g.map.clone())
        } else {
            None
        }
    }

    /// Store a freshly fetched alias map into RAM and SQLite if `guard` is still valid.
    pub(crate) fn store_aliases(&self, guard: &SessionGuard, aliases: HashMap<String, String>) {
        if !self.check_session_guard(guard) {
            return;
        }
        let uid = guard
            .uid
            .clone()
            .or_else(|| self.current_uid())
            .unwrap_or_default();
        let key = format!("{}:{uid}", guard.session_gen);
        if let Ok(js) = serde_json::to_string(&aliases) {
            self.db.set_setting("user_aliases", &js);
        }
        if let Ok(mut g) = self.alias_cache.lock() {
            g.key = key;
            g.fetched_at = Some(Instant::now());
            g.map = aliases;
        }
    }

    /// Immediately apply a single alias update or removal to RAM cache, SQLite, and dependent caches.
    pub(crate) fn apply_single_alias(&self, guard: &SessionGuard, uid: &str, alias: &str) {
        let uid = uid.trim();
        if uid.is_empty() || !self.check_session_guard(guard) {
            return;
        }
        let mut map = self.cached_aliases();
        let trimmed = alias.trim();
        if trimmed.is_empty() {
            map.remove(uid);
        } else {
            map.insert(uid.to_string(), trimmed.to_string());
        }
        self.store_aliases(guard, map);
        self.presence_caches.invalidate_user_mini(uid);
        self.msg_caches.clear_all();
    }

    /// Look up the custom alias for `uid` if one is set.
    pub(crate) fn alias_for_uid(&self, uid: &str) -> Option<String> {
        let uid = uid.trim();
        if uid.is_empty() || uid == "0" {
            return None;
        }
        let key = self.alias_cache_key();
        if let Ok(g) = self.alias_cache.lock()
            && g.key == key
        {
            return g
                .map
                .get(uid)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        self.cached_aliases()
            .get(uid)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    /// Resolve display name for `uid`, giving custom user alias highest precedence over `fallback`.
    pub(crate) fn resolve_display_name(&self, uid: &str, fallback: &str) -> String {
        self.alias_for_uid(uid)
            .unwrap_or_else(|| fallback.to_string())
    }

    /// Merge `user_names` from SQLite with custom `user_aliases` (aliases win).
    pub(crate) fn user_names_with_aliases(&self) -> HashMap<String, String> {
        let mut names = self.db.user_names();
        for (uid, al) in self.cached_aliases() {
            let trimmed = al.trim();
            if !uid.trim().is_empty() && !trimmed.is_empty() {
                names.insert(uid, trimmed.to_string());
            }
        }
        names
    }
}
