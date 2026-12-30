//! Scoped GPUI entity store for Sticker, Emoji, GIF picker, reaction sprite positions, and greeting stickers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::EventEmitter;
use zalo_content::reaction::{canonical_reaction_icon, norm_icon, official_reaction_code};
use zalo_domain::model as domain;

use super::types::{AppEvent, PickerTarget};

/// Default sprite positions (51 cols x 41 rows) for the 6 standard Zalo reaction icons.
pub const REACTION_SPRITE_POS: &[(&str, &str)] = &[
    ("/-heart", "84% 72.5%"),
    ("/-strong", "84% 82.5%"),
    (":>", "82% 7.5%"),
    (":o", "84% 20%"),
    (":-((", "84% 2.5%"),
    (":-h", "84% 5%"),
];

pub const QUICK_REACTION_CODES: &[&str] = &["/-heart", "/-strong", ":>", ":o", ":-((", ":-h"];

#[derive(Debug)]
pub struct PickerStore {
    pub sticker_open: bool,
    pub target: PickerTarget,
    pub pick_tab: usize,
    pub sticker_kw: String,
    pub sticker_hits: Vec<domain::StickerHit>,
    pub sticker_packs: Vec<domain::StickerPack>,
    pub sticker_store_packs: Vec<domain::StickerPack>,
    pub saved_packs: Vec<domain::StickerPack>,
    pub owned_packs: Vec<i64>,
    pub sticker_pack_hits: HashMap<i64, Vec<domain::StickerHit>>,
    pub sticker_pack_loading: Vec<i64>,
    pub sticker_preview_detail: Option<domain::StickerPack>,
    pub sticker_cat: i64,
    pub sticker_loading: bool,
    pub sticker_recent: Vec<domain::RecentSticker>,
    pub sticker_search_gen: u64,
    pub sticker_suggest_seq: u64,
    pub sticker_searching: bool,
    pub sticker_search_err: String,
    pub gif_items: Vec<domain::GifItem>,
    pub gif_loading: bool,
    pub gif_err: String,
    pub gif_search_gen: u64,
    pub pick_big: bool,
    pub pick_store_view: bool,
    pub pick_store_tab: usize,
    pub pick_pack_view: Option<i64>,
    pub pick_pack_from_store: bool,
    pub emoji_entries: Vec<domain::EmojiEntry>,

    // Moved out of static globals in `media_actions.rs`, `ui/reaction.rs`, and `ui/rich.rs`:
    pub pack_inflight_locks: HashMap<i64, Arc<tokio::sync::Mutex<()>>>,
    pub reaction_sprite_positions: HashMap<String, String>,
    pub greeting_hello: Option<Vec<domain::StickerHit>>,
    pub greeting_hello_inflight: bool,
    pub greeting_packs: HashMap<i64, Vec<domain::StickerHit>>,
    pub greeting_packs_inflight: HashSet<i64>,
}

impl Default for PickerStore {
    fn default() -> Self {
        Self::new(Vec::new(), Vec::new())
    }
}

impl EventEmitter<AppEvent> for PickerStore {}

impl PickerStore {
    pub fn new(
        saved_packs: Vec<domain::StickerPack>,
        sticker_recent: Vec<domain::RecentSticker>,
    ) -> Self {
        Self {
            sticker_open: false,
            target: PickerTarget::MainComposer,
            pick_tab: 0,
            sticker_kw: String::new(),
            sticker_hits: Vec::new(),
            sticker_packs: saved_packs.clone(),
            sticker_store_packs: Vec::new(),
            saved_packs,
            owned_packs: Vec::new(),
            sticker_pack_hits: HashMap::new(),
            sticker_pack_loading: Vec::new(),
            sticker_preview_detail: None,
            sticker_cat: 0,
            sticker_loading: false,
            sticker_recent,
            sticker_search_gen: 0,
            sticker_suggest_seq: 0,
            sticker_searching: false,
            sticker_search_err: String::new(),
            gif_items: Vec::new(),
            gif_loading: false,
            gif_err: String::new(),
            gif_search_gen: 0,
            pick_big: false,
            pick_store_view: false,
            pick_store_tab: 0,
            pick_pack_view: None,
            pick_pack_from_store: false,
            emoji_entries: Vec::new(),
            pack_inflight_locks: HashMap::new(),
            reaction_sprite_positions: default_reaction_sprite_map(),
            greeting_hello: None,
            greeting_hello_inflight: false,
            greeting_packs: HashMap::new(),
            greeting_packs_inflight: HashSet::new(),
        }
    }

    pub fn pack_inflight_lock(&mut self, cat: i64) -> Arc<tokio::sync::Mutex<()>> {
        self.pack_inflight_locks
            .entry(cat)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub(crate) fn downloaded_packs(
        &self,
        engine: &zalo_engine::ZaloEngine,
    ) -> Vec<domain::StickerPack> {
        engine.stickers().merge_packs(
            &self.saved_packs,
            &self.owned_packs,
            &self.sticker_store_packs,
        )
    }

    pub fn prime_reaction_positions(&mut self, entries: &[domain::EmojiEntry]) {
        for e in entries {
            let c = norm_icon(&e.code);
            let pos = e.pos.trim();
            if c.is_empty() || pos.is_empty() {
                continue;
            }
            if let Some((canon, _)) = official_reaction_code(c) {
                self.reaction_sprite_positions
                    .insert(canon.to_string(), pos.to_string());
            } else if matches!(
                c.to_ascii_lowercase().as_str(),
                "/-beer" | "/-coffee" | "/-cake"
            ) {
                self.reaction_sprite_positions
                    .insert(c.to_ascii_lowercase(), pos.to_string());
            }
        }
    }

    pub fn reaction_sprite_pos(&self, code: &str) -> Option<String> {
        let c = norm_icon(code);
        if c.is_empty() {
            return None;
        }
        if let Some(pos) = self.reaction_sprite_positions.get(c) {
            return Some(pos.clone());
        }
        let canon = canonical_reaction_icon(c);
        self.reaction_sprite_positions.get(canon.as_ref()).cloned()
    }

    pub fn clear_greeting_cache(&mut self) {
        self.greeting_hello = None;
        self.greeting_hello_inflight = false;
        self.greeting_packs.clear();
        self.greeting_packs_inflight.clear();
    }

    pub fn reset(&mut self) {
        self.sticker_open = false;
        self.target = PickerTarget::MainComposer;
        self.saved_packs.clear();
        self.owned_packs.clear();
        self.sticker_packs.clear();
        self.sticker_store_packs.clear();
        self.sticker_pack_hits.clear();
        self.sticker_pack_loading.clear();
        self.sticker_preview_detail = None;
        self.sticker_recent.clear();
        self.sticker_hits.clear();
        self.sticker_kw.clear();
        self.sticker_search_gen = self.sticker_search_gen.wrapping_add(1);
        self.sticker_suggest_seq = self.sticker_suggest_seq.wrapping_add(1);
        self.sticker_searching = false;
        self.sticker_search_err.clear();
        self.gif_items.clear();
        self.gif_loading = false;
        self.gif_err.clear();
        self.pick_store_view = false;
        self.pick_pack_view = None;
        self.pack_inflight_locks.clear();
        self.clear_greeting_cache();
    }
}

fn default_reaction_sprite_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    for (code, pos) in REACTION_SPRITE_POS {
        map.insert(norm_icon(code).to_string(), (*pos).to_string());
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use zalo_content::reaction::OFFICIAL_REACTIONS;

    #[test]
    fn prime_reaction_positions_caches_all_82_official_and_rejects_arbitrary_colon() {
        let mut store = PickerStore::default();
        store.reaction_sprite_positions.clear();
        let mut entries: Vec<domain::EmojiEntry> = OFFICIAL_REACTIONS
            .iter()
            .enumerate()
            .map(|(i, (_, code, _))| domain::EmojiEntry {
                code: (*code).to_string(),
                pos: format!("{}% 0%", i),
                index: i + 1,
            })
            .collect();
        entries.push(domain::EmojiEntry {
            code: ":party:".into(),
            pos: "99% 99%".into(),
            index: 999,
        });
        entries.push(domain::EmojiEntry {
            code: "/-beer".into(),
            pos: "50% 50%".into(),
            index: 64,
        });

        store.prime_reaction_positions(&entries);

        for (i, (_, code, _)) in OFFICIAL_REACTIONS.iter().enumerate() {
            assert_eq!(
                store.reaction_sprite_pos(code).as_deref(),
                Some(format!("{}% 0%", i).as_str()),
                "missing official reaction sprite pos for {code}"
            );
        }
        assert_eq!(
            store.reaction_sprite_pos("/-beer").as_deref(),
            Some("50% 50%")
        );
        assert_eq!(
            store.reaction_sprite_pos("👍").as_deref(),
            store.reaction_sprite_pos("/-strong").as_deref()
        );
        assert_eq!(store.reaction_sprite_pos(":party:"), None);
    }
}
