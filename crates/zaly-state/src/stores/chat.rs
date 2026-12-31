//! Scoped GPUI entity store for active chat messages, paging, search, polls, and transient UI caches.

use std::collections::{HashMap, HashSet, VecDeque};

use gpui::EventEmitter;
use zalo_content::rich::RichMessage;
use zalo_content::text::bank_card::BankCardInfo;
use zalo_domain::model as domain;

use super::types::{AppEvent, ChatScrollRequest, ReactionBurst};

pub const MSG_WINDOW_MAX: usize = 200;
pub const MSG_WINDOW_KEEP: usize = 160;
pub const POLL_CACHE_CAP: usize = 256;
pub const HYDRATE_CACHE_MAX: usize = 160;
pub const LINK_PREVIEW_CACHE_MAX: usize = 160;
pub const BANKCARD_CACHE_MAX: usize = 256;
pub const ZINSTANT_CACHE_MAX: usize = 160;
pub const OA_ACTION_CHECKED_CAP: usize = 512;

/// Stable identity key for a selected chat message that survives list prepends, window trims, and deletions.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SelectedMsgKey {
    pub id: Option<String>,
    pub cli_id: Option<String>,
    pub fallback: Option<(i64, String)>,
}

impl SelectedMsgKey {
    pub fn from_message(msg: &domain::Message) -> Option<Self> {
        let id = (!msg.id.trim().is_empty()).then(|| msg.id.clone());
        let cli_id = (!msg.cli_id.trim().is_empty()).then(|| msg.cli_id.clone());
        if id.is_none() && cli_id.is_none() {
            if msg.ts == 0 && msg.sender_uid.trim().is_empty() {
                None
            } else {
                Some(Self {
                    id: None,
                    cli_id: None,
                    fallback: Some((msg.ts, msg.sender_uid.trim().to_string())),
                })
            }
        } else {
            Some(Self {
                id,
                cli_id,
                fallback: None,
            })
        }
    }

    pub fn matches(&self, msg: &domain::Message) -> bool {
        if let Some(ref id) = self.id {
            return !msg.id.is_empty() && msg.id == *id;
        }
        if let Some(ref cli_id) = self.cli_id {
            return !msg.cli_id.is_empty() && msg.cli_id == *cli_id;
        }
        if let Some((ts, ref sender_uid)) = self.fallback {
            return msg.id.trim().is_empty()
                && msg.cli_id.trim().is_empty()
                && msg.ts == ts
                && msg.sender_uid.trim() == sender_uid;
        }
        false
    }
}

#[derive(Debug)]
pub struct ChatStore {
    pub messages: Vec<domain::Message>,
    pub loading_chat: bool,
    pub chat_seq: u64,
    pub has_older: bool,
    pub has_newer: bool,
    pub load_older_busy: bool,
    pub load_older_tid: Option<(String, u64)>,
    pub load_newer_busy: bool,
    pub load_newer_tid: Option<(String, u64)>,
    pub at_bottom: bool,
    pub unread_below: usize,
    pub scroll_seq: u64,
    pub scroll_request: Option<ChatScrollRequest>,
    pub flash_ts: i64,
    pub typing_until: u64,
    pub uploads: HashMap<String, (i64, i64)>,
    pub chat_search_open: bool,
    pub chat_search_q: String,
    pub chat_search_filter: domain::ChatSearchFilter,
    pub chat_search_senders: Vec<(String, String)>,
    pub chat_search_senders_tid: Option<String>,
    pub chat_search_senders_seq: u64,
    pub chat_search_seq: u64,
    pub chat_search_hits: Vec<domain::SearchHit>,
    pub chat_search_idx: usize,
    pub select_mode: bool,
    pub selected_msgs: Vec<SelectedMsgKey>,
    pub select_anchor_idx: Option<usize>,
    pub drag_select_active: bool,
    pub drag_select_additive: bool,
    pub saved_files: HashMap<String, String>,
    pub saved_albums: HashMap<String, String>,
    pub sent_folder_dirs: HashMap<String, String>,
    pub extracted_folders: HashMap<String, String>,
    pub downloading_files: HashSet<String>,
    pub file_download_progress: HashMap<String, (u64, Option<u64>)>,
    pub playing_voice_url: Option<String>,
    pub voice_elapsed_secs: f32,
    pub voice_duration_secs: f32,
    pub voice_playback_gen: u64,
    pub voice_temp_path: Option<std::path::PathBuf>,
    pub pending_own_reacts: Vec<(String, String, i64)>,
    pub inflight_reacts: HashSet<(String, String, String)>,
    pub heart_bursts: Vec<ReactionBurst>,
    pub burst_seq: u64,
    pub poll_rev: u64,
    pub poll_cache: HashMap<i64, domain::PollInfo>,
    pub hidden_msgs_cache: Vec<domain::HiddenMsgItem>,
    pub recalled_msgs: Vec<domain::HiddenMsgItem>,
    pub recalled_total: usize,
    pub recalled_has_more: bool,
    pub recalled_loading: bool,
    pub reveal_hidden_msgs: bool,

    // Transient UI caches moved out of `zaly-ui` global statics:
    pub zinstant_payloads: HashMap<String, Option<String>>,
    pub zinstant_order: VecDeque<String>,
    pub zinstant_inflight: HashSet<String>,
    pub hydrated_rich: HashMap<String, Result<RichMessage, ()>>,
    pub hydrated_rich_order: VecDeque<String>,
    pub hydrated_rich_inflight: HashSet<String>,
    pub link_previews: HashMap<String, Option<domain::LinkMeta>>,
    pub link_previews_order: VecDeque<String>,
    pub link_previews_inflight: HashSet<String>,
    pub bankcards: HashMap<String, Option<BankCardInfo>>,
    pub bankcards_inflight: HashSet<String>,
    pub recalled_expanded: HashSet<String>,
    pub file_disk_checked: HashSet<String>,
    pub poll_fetched_once: HashSet<i64>,
    pub poll_voter_fetched: HashSet<String>,
    pub in_flight_cloud: HashSet<String>,
    pub oa_actions_in_flight: HashSet<String>,
    pub oa_actions_consumed: HashSet<String>,
    pub(crate) oa_actions_checked: HashSet<String>,
}

impl Default for ChatStore {
    fn default() -> Self {
        Self::new()
    }
}

impl EventEmitter<AppEvent> for ChatStore {}

impl ChatStore {
    pub fn new() -> Self {
        Self {
            messages: Vec::new(),
            loading_chat: false,
            chat_seq: 0,
            has_older: true,
            has_newer: false,
            load_older_busy: false,
            load_older_tid: None,
            load_newer_busy: false,
            load_newer_tid: None,
            at_bottom: true,
            unread_below: 0,
            scroll_seq: 0,
            scroll_request: None,
            flash_ts: 0,
            typing_until: 0,
            uploads: HashMap::new(),
            chat_search_open: false,
            chat_search_q: String::new(),
            chat_search_filter: domain::ChatSearchFilter::default(),
            chat_search_senders: Vec::new(),
            chat_search_senders_tid: None,
            chat_search_senders_seq: 0,
            chat_search_seq: 0,
            chat_search_hits: Vec::new(),
            chat_search_idx: 0,
            select_mode: false,
            selected_msgs: Vec::new(),
            select_anchor_idx: None,
            drag_select_active: false,
            drag_select_additive: true,
            saved_files: HashMap::new(),
            saved_albums: HashMap::new(),
            sent_folder_dirs: HashMap::new(),
            extracted_folders: HashMap::new(),
            downloading_files: HashSet::new(),
            file_download_progress: HashMap::new(),
            playing_voice_url: None,
            voice_elapsed_secs: 0.0,
            voice_duration_secs: 0.0,
            voice_playback_gen: 0,
            voice_temp_path: None,
            pending_own_reacts: Vec::new(),
            inflight_reacts: HashSet::new(),
            heart_bursts: Vec::new(),
            burst_seq: 0,
            poll_rev: 0,
            poll_cache: HashMap::new(),
            hidden_msgs_cache: Vec::new(),
            recalled_msgs: Vec::new(),
            recalled_total: 0,
            recalled_has_more: false,
            recalled_loading: false,
            reveal_hidden_msgs: false,
            zinstant_payloads: HashMap::new(),
            zinstant_order: VecDeque::new(),
            zinstant_inflight: HashSet::new(),
            hydrated_rich: HashMap::new(),
            hydrated_rich_order: VecDeque::new(),
            hydrated_rich_inflight: HashSet::new(),
            link_previews: HashMap::new(),
            link_previews_order: VecDeque::new(),
            link_previews_inflight: HashSet::new(),
            bankcards: HashMap::new(),
            bankcards_inflight: HashSet::new(),
            recalled_expanded: HashSet::new(),
            file_disk_checked: HashSet::new(),
            poll_fetched_once: HashSet::new(),
            poll_voter_fetched: HashSet::new(),
            in_flight_cloud: HashSet::new(),
            oa_actions_in_flight: HashSet::new(),
            oa_actions_consumed: HashSet::new(),
            oa_actions_checked: HashSet::new(),
        }
    }

    pub fn cache_poll_info(&mut self, poll_id: i64, info: domain::PollInfo, active_modal_pid: i64) {
        if poll_id <= 0 {
            return;
        }
        if !self.poll_cache.contains_key(&poll_id) && self.poll_cache.len() >= POLL_CACHE_CAP {
            if let Some(&evict_key) = self.poll_cache.keys().find(|&&k| k != active_modal_pid) {
                self.poll_cache.remove(&evict_key);
            } else {
                self.poll_cache.clear();
            }
        }
        self.poll_cache.insert(poll_id, info);
    }

    pub fn cache_zinstant_payload(&mut self, key: String, val: Option<String>) {
        if !self.zinstant_payloads.contains_key(&key) {
            while self.zinstant_payloads.len() >= ZINSTANT_CACHE_MAX {
                if let Some(old) = self.zinstant_order.pop_front() {
                    self.zinstant_payloads.remove(&old);
                } else {
                    self.zinstant_payloads.clear();
                    break;
                }
            }
            self.zinstant_order.push_back(key.clone());
        }
        self.zinstant_payloads.insert(key, val);
    }

    pub fn cache_hydrated_rich(&mut self, key: String, val: Result<RichMessage, ()>) {
        if !self.hydrated_rich.contains_key(&key) {
            while self.hydrated_rich.len() >= HYDRATE_CACHE_MAX {
                if let Some(old) = self.hydrated_rich_order.pop_front() {
                    self.hydrated_rich.remove(&old);
                } else {
                    self.hydrated_rich.clear();
                    break;
                }
            }
            self.hydrated_rich_order.push_back(key.clone());
        }
        self.hydrated_rich.insert(key, val);
    }

    pub fn cache_link_preview(&mut self, key: String, val: Option<domain::LinkMeta>) {
        if !self.link_previews.contains_key(&key) {
            while self.link_previews.len() >= LINK_PREVIEW_CACHE_MAX {
                if let Some(old) = self.link_previews_order.pop_front() {
                    self.link_previews.remove(&old);
                } else {
                    self.link_previews.clear();
                    break;
                }
            }
            self.link_previews_order.push_back(key.clone());
        }
        self.link_previews.insert(key, val);
    }

    pub fn cache_bankcard(&mut self, url: String, info: Option<BankCardInfo>) {
        if self.bankcards.len() >= BANKCARD_CACHE_MAX
            && !self.bankcards.contains_key(&url)
            && let Some(evict_k) = self.bankcards.keys().next().cloned()
        {
            self.bankcards.remove(&evict_k);
        }
        self.bankcards.insert(url, info);
    }

    pub fn clear_transient_caches(&mut self) {
        self.zinstant_payloads.clear();
        self.zinstant_order.clear();
        self.zinstant_inflight.clear();
        self.hydrated_rich.clear();
        self.hydrated_rich_order.clear();
        self.hydrated_rich_inflight.clear();
        self.link_previews.clear();
        self.link_previews_order.clear();
        self.link_previews_inflight.clear();
        self.bankcards.clear();
        self.bankcards_inflight.clear();
        self.recalled_expanded.clear();
        self.file_disk_checked.clear();
        self.poll_fetched_once.clear();
        self.poll_voter_fetched.clear();
        self.in_flight_cloud.clear();
        self.inflight_reacts.clear();
    }

    pub fn is_oa_action_in_flight(&self, action_key: &str) -> bool {
        self.oa_actions_in_flight.contains(action_key)
    }

    pub fn is_oa_action_consumed(&self, action_key: &str) -> bool {
        self.oa_actions_consumed.contains(action_key)
    }

    pub fn mark_oa_action_consumed(&mut self, action_key: String) {
        self.oa_actions_in_flight.remove(&action_key);
        self.oa_actions_consumed.insert(action_key);
    }

    pub(crate) fn record_oa_action_checked(&mut self, action_key: String) -> bool {
        if self.oa_actions_checked.contains(&action_key) {
            return false;
        }
        if self.oa_actions_checked.len() >= OA_ACTION_CHECKED_CAP {
            self.oa_actions_checked.clear();
        }
        self.oa_actions_checked.insert(action_key)
    }

    pub fn is_msg_selected(&self, msg: &domain::Message) -> bool {
        self.selected_msgs.iter().any(|k| k.matches(msg))
    }

    pub fn is_idx_selected(&self, idx: usize) -> bool {
        self.messages
            .get(idx)
            .is_some_and(|m| self.is_msg_selected(m))
    }

    pub fn selected_count(&self) -> usize {
        self.selected_msgs.len()
    }

    pub fn any_selected_mine(&self) -> bool {
        self.messages
            .iter()
            .any(|m| m.mine && self.is_msg_selected(m))
    }

    pub fn selected_indices(&self) -> Vec<usize> {
        self.messages
            .iter()
            .enumerate()
            .filter_map(|(idx, m)| self.is_msg_selected(m).then_some(idx))
            .collect()
    }

    pub fn selected_messages_snapshot(&self) -> Vec<domain::Message> {
        self.messages
            .iter()
            .filter(|m| self.is_msg_selected(m))
            .cloned()
            .collect()
    }

    pub fn toggle_selected_message(&mut self, msg: &domain::Message) -> bool {
        let Some(key) = SelectedMsgKey::from_message(msg) else {
            return false;
        };
        if !self.select_mode {
            self.select_mode = true;
        }
        if let Some(pos) = self
            .selected_msgs
            .iter()
            .position(|existing| existing == &key || existing.matches(msg))
        {
            self.selected_msgs.remove(pos);
            false
        } else {
            self.selected_msgs.push(key);
            true
        }
    }

    /// Select or deselect an inclusive contiguous range `[a..=b]` of messages with no size cap.
    pub fn apply_selected_range(&mut self, from_idx: usize, to_idx: usize, select: bool) {
        if self.messages.is_empty() {
            return;
        }
        let lo = from_idx.min(to_idx).min(self.messages.len() - 1);
        let hi = from_idx.max(to_idx).min(self.messages.len() - 1);
        if select && !self.select_mode {
            self.select_mode = true;
        }
        for idx in lo..=hi {
            let Some(msg) = self.messages.get(idx) else {
                continue;
            };
            let Some(key) = SelectedMsgKey::from_message(msg) else {
                continue;
            };
            if select {
                if !self
                    .selected_msgs
                    .iter()
                    .any(|existing| existing == &key || existing.matches(msg))
                {
                    self.selected_msgs.push(key);
                }
            } else if let Some(pos) = self
                .selected_msgs
                .iter()
                .position(|existing| existing == &key || existing.matches(msg))
            {
                self.selected_msgs.remove(pos);
            }
        }
    }

    pub fn prune_selected_msgs(&mut self) {
        if self.selected_msgs.is_empty() {
            return;
        }
        self.selected_msgs
            .retain(|key| self.messages.iter().any(|m| key.matches(m)));
    }

    /// Prune only selected keys whose target message has been recalled, preserving all
    /// non-recalled selections and exiting `select_mode` only if `selected_msgs` becomes empty.
    pub fn prune_recalled_selected_msgs(&mut self) {
        if self.selected_msgs.is_empty() {
            return;
        }
        self.selected_msgs.retain(|key| {
            !self.messages.iter().any(|m| {
                key.matches(m) && (m.recalled || m.kind == "chat.undo" || m.kind == "recall")
            })
        });
        if self.selected_msgs.is_empty() && self.select_mode {
            self.select_mode = false;
            self.select_anchor_idx = None;
            self.drag_select_active = false;
        }
    }

    pub fn reset_chat_search(&mut self) {
        self.chat_search_open = false;
        self.chat_search_q.clear();
        self.chat_search_filter = domain::ChatSearchFilter::default();
        self.chat_search_senders.clear();
        self.chat_search_senders_tid = None;
        self.chat_search_senders_seq = self.chat_search_senders_seq.wrapping_add(1);
        self.chat_search_seq = self.chat_search_seq.wrapping_add(1);
        self.chat_search_hits.clear();
        self.chat_search_idx = 0;
    }

    pub fn reset(&mut self) {
        self.chat_seq = self.chat_seq.wrapping_add(1);
        self.messages.clear();
        self.loading_chat = false;
        self.has_older = true;
        self.has_newer = false;
        self.load_older_busy = false;
        self.load_older_tid = None;
        self.load_newer_busy = false;
        self.load_newer_tid = None;
        self.at_bottom = true;
        self.unread_below = 0;
        self.scroll_seq = 0;
        self.scroll_request = None;
        self.flash_ts = 0;
        self.typing_until = 0;
        self.uploads.clear();
        self.reset_chat_search();
        self.select_mode = false;
        self.selected_msgs.clear();
        self.select_anchor_idx = None;
        self.drag_select_active = false;
        self.drag_select_additive = true;
        self.saved_files.clear();
        self.saved_albums.clear();
        self.sent_folder_dirs.clear();
        self.extracted_folders.clear();
        self.downloading_files.clear();
        self.file_download_progress.clear();
        self.playing_voice_url = None;
        self.voice_elapsed_secs = 0.0;
        self.voice_duration_secs = 0.0;
        self.voice_playback_gen = self.voice_playback_gen.wrapping_add(1);
        self.voice_temp_path = None;
        self.pending_own_reacts.clear();
        self.inflight_reacts.clear();
        self.heart_bursts.clear();
        self.poll_cache.clear();
        self.hidden_msgs_cache.clear();
        self.recalled_msgs.clear();
        self.recalled_total = 0;
        self.recalled_has_more = false;
        self.recalled_loading = false;
        self.reveal_hidden_msgs = false;
        self.oa_actions_in_flight.clear();
        self.oa_actions_consumed.clear();
        self.oa_actions_checked.clear();
        self.clear_transient_caches();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_cache_enforces_cap_preserving_active_modal_poll() {
        let mut s = ChatStore::new();
        for i in 1..=(POLL_CACHE_CAP as i64 + 5) {
            s.cache_poll_info(
                i,
                domain::PollInfo {
                    poll_id: i,
                    ..Default::default()
                },
                1,
            );
        }
        assert!(s.poll_cache.len() <= POLL_CACHE_CAP);
        assert!(s.poll_cache.contains_key(&1));
    }

    #[test]
    fn reset_clears_messages_and_transient_caches() {
        let mut s = ChatStore::new();
        s.messages.push(domain::Message::default());
        s.cache_zinstant_payload("https://z/1".into(), Some("<html/>".into()));
        s.recalled_expanded.insert("m1".into());
        s.inflight_reacts
            .insert(("t1".into(), "m1".into(), "🔥".into()));
        s.oa_actions_in_flight.insert("m1:abc".into());
        s.oa_actions_consumed.insert("m2:def".into());
        s.record_oa_action_checked("m3:ghi".into());
        s.file_download_progress
            .insert("https://cdn.zdn.vn/a.mp4".into(), (1024, Some(4096)));
        let old_seq = s.chat_seq;

        s.reset();
        assert!(s.messages.is_empty());
        assert!(s.zinstant_payloads.is_empty());
        assert!(s.recalled_expanded.is_empty());
        assert!(s.inflight_reacts.is_empty());
        assert!(s.oa_actions_in_flight.is_empty());
        assert!(s.oa_actions_consumed.is_empty());
        assert!(s.oa_actions_checked.is_empty());
        assert!(s.file_download_progress.is_empty());
        assert_eq!(s.chat_seq, old_seq + 1);
    }

    #[test]
    fn selected_msgs_stay_locked_to_message_identity_across_prepend_trim_and_delete() {
        let make_msg = |id: &str, cli_id: &str, ts: i64, mine: bool| domain::Message {
            id: id.into(),
            cli_id: cli_id.into(),
            ts,
            mine,
            text: format!("msg-{id}"),
            ..Default::default()
        };

        let mut s = ChatStore {
            messages: vec![
                make_msg("m10", "c10", 100, false),
                make_msg("m11", "c11", 101, true),
                make_msg("m12", "c12", 102, false),
            ],
            ..Default::default()
        };
        assert!(s.toggle_selected_message(&s.messages[1].clone()));
        assert_eq!(s.selected_indices(), vec![1]);
        assert!(s.any_selected_mine());

        // Prepend older messages (simulates load_older): m11 shifts from idx 1 to idx 3.
        let mut prepended = vec![
            make_msg("m08", "c08", 98, false),
            make_msg("m09", "c09", 99, false),
        ];
        prepended.append(&mut s.messages);
        s.messages = prepended;
        assert!(!s.is_idx_selected(1));
        assert!(s.is_idx_selected(3));
        assert_eq!(s.selected_indices(), vec![3]);
        assert_eq!(s.selected_messages_snapshot()[0].id, "m11");

        // Spoofed message with colliding cli_id but different server id must NOT match.
        let spoofed = make_msg("m99", "c11", 105, false);
        assert!(!s.is_msg_selected(&spoofed));

        // Realtime delete of an earlier message (m08) keeps m11 selected at idx 2.
        s.messages.remove(0);
        s.prune_selected_msgs();
        assert_eq!(s.selected_indices(), vec![2]);
        assert_eq!(s.selected_messages_snapshot()[0].id, "m11");

        // Window trim evicting m11 drops its key instead of selecting a neighbor.
        s.messages.retain(|m| m.id != "m11");
        s.prune_selected_msgs();
        assert_eq!(s.selected_count(), 0);
        assert!(s.selected_indices().is_empty());
    }

    #[test]
    fn selected_msg_key_falls_back_to_ts_and_sender_uid_when_ids_are_empty() {
        let m_no_ids = domain::Message {
            id: String::new(),
            cli_id: String::new(),
            ts: 1_700_000_000_123,
            sender_uid: "u-9".into(),
            text: "ephemeral".into(),
            ..Default::default()
        };
        let key = SelectedMsgKey::from_message(&m_no_ids).expect("fallback key created");
        assert_eq!(key.id, None);
        assert_eq!(key.cli_id, None);
        assert_eq!(key.fallback, Some((1_700_000_000_123, "u-9".to_string())));
        assert!(key.matches(&m_no_ids));

        // Different timestamp or sender must not collide.
        let other = domain::Message {
            ts: 1_700_000_000_124,
            sender_uid: "u-9".into(),
            ..Default::default()
        };
        assert!(!key.matches(&other));

        // Completely empty message (no id, no cli_id, ts == 0, empty sender_uid) yields None.
        assert!(SelectedMsgKey::from_message(&domain::Message::default()).is_none());
    }
}
