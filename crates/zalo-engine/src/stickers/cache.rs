//! Instance-owned bounded caches for sticker sprites, greeting/search suggestions, and emoji assets.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use zalo_domain::model::sticker::{EmojiPack, StickerHit, StickerSpriteMeta};

pub(crate) const STICKER_SPRITE_CACHE_MAX: usize = 256;
pub(crate) const EMOJI_CELL_CACHE_MAX: usize = 128;

#[derive(Debug)]
pub(crate) struct StickerSpriteCache {
    map: HashMap<i64, Option<StickerSpriteMeta>>,
    order: VecDeque<i64>,
}

impl Default for StickerSpriteCache {
    fn default() -> Self {
        Self::new()
    }
}

impl StickerSpriteCache {
    pub(crate) fn new() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub(crate) fn get(&self, id: &i64) -> Option<&Option<StickerSpriteMeta>> {
        self.map.get(id)
    }

    pub(crate) fn insert(&mut self, id: i64, val: Option<StickerSpriteMeta>) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.map.entry(id) {
            e.insert(val);
            return;
        }
        while self.map.len() >= STICKER_SPRITE_CACHE_MAX {
            let Some(oldest) = self.order.pop_front() else {
                self.map.clear();
                break;
            };
            self.map.remove(&oldest);
        }
        self.order.push_back(id);
        self.map.insert(id, val);
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
}

#[derive(Debug, Default)]
pub(crate) struct EmojiCellCache {
    map: HashMap<String, Vec<u8>>,
    order: VecDeque<String>,
}

impl EmojiCellCache {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn get(&self, key: &str) -> Option<&Vec<u8>> {
        self.map.get(key)
    }

    pub(crate) fn insert(&mut self, key: String, bytes: Vec<u8>) {
        if let std::collections::hash_map::Entry::Occupied(mut e) = self.map.entry(key.clone()) {
            e.insert(bytes);
            return;
        }
        while self.map.len() >= EMOJI_CELL_CACHE_MAX {
            let Some(oldest) = self.order.pop_front() else {
                self.map.clear();
                break;
            };
            self.map.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.map.insert(key, bytes);
    }

    pub(crate) fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
}

#[derive(Clone, Debug)]
pub(crate) struct EmojiSpriteMeta {
    pub(crate) path: PathBuf,
    pub(crate) mime: &'static str,
    pub(crate) cols: u32,
    pub(crate) rows: u32,
}

#[derive(Debug)]
pub(crate) struct EmojiRuntime {
    pub(crate) pack: Option<EmojiPack>,
    pub(crate) map: HashMap<String, String>,
    /// Maximum key byte length (capped at 16) for each leading byte `0..=255`.
    pub(crate) first_byte_max_len: [u8; 256],
    pub(crate) sprite_meta: Option<EmojiSpriteMeta>,
    pub(crate) sheet: Option<image::DynamicImage>,
    pub(crate) last_used: Instant,
    pub(crate) reaper_active: bool,
}

impl EmojiRuntime {
    pub(crate) fn rebuild_first_byte_index(&mut self) {
        self.first_byte_max_len = [0u8; 256];
        for key in self.map.keys() {
            if let Some(&first) = key.as_bytes().first() {
                let len = key.len().min(16) as u8;
                let slot = &mut self.first_byte_max_len[first as usize];
                if len > *slot {
                    *slot = len;
                }
            }
        }
    }
}

impl Default for EmojiRuntime {
    fn default() -> Self {
        Self {
            pack: None,
            map: HashMap::new(),
            first_byte_max_len: [0u8; 256],
            sprite_meta: None,
            sheet: None,
            last_used: Instant::now(),
            reaper_active: false,
        }
    }
}

/// Instance-owned caches for sticker sprites, greeting/search stickers, and emoji assets.
#[derive(Debug)]
pub struct StickerCaches {
    pub(crate) sprite_cache: Mutex<StickerSpriteCache>,
    pub(crate) hello_cache: Mutex<Option<Vec<StickerHit>>>,
    pub(crate) suggest_cache: Mutex<HashMap<String, Vec<StickerHit>>>,
    pub(crate) emoji_cells: Mutex<EmojiCellCache>,
    pub(crate) emoji_runtime: Mutex<EmojiRuntime>,
    pub(crate) emoji_inflight: Arc<tokio::sync::Mutex<()>>,
}

impl Default for StickerCaches {
    fn default() -> Self {
        Self {
            sprite_cache: Mutex::new(StickerSpriteCache::new()),
            hello_cache: Mutex::new(None),
            suggest_cache: Mutex::new(HashMap::new()),
            emoji_cells: Mutex::new(EmojiCellCache::new()),
            emoji_runtime: Mutex::new(EmojiRuntime::default()),
            emoji_inflight: Arc::new(tokio::sync::Mutex::new(())),
        }
    }
}

impl StickerCaches {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) {
        if let Ok(mut g) = self.sprite_cache.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.hello_cache.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.suggest_cache.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.emoji_cells.lock() {
            g.clear();
        }
        if let Ok(mut g) = self.emoji_runtime.lock() {
            g.sheet = None;
        }
    }
}
