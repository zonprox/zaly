//! Byte-budget LRU pool internals and statistics for [`crate::media_cache::MediaCache`].

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use gpui::RenderImage;

pub const MAX_AVATAR_ENTRIES: usize = 400;
pub const MAX_AVATAR_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_MEDIA_ENTRIES: usize = 96;
pub const MAX_MEDIA_BYTES: usize = 28 * 1024 * 1024;
pub const MAX_LIGHTBOX_ENTRIES: usize = 2;
pub const MAX_LIGHTBOX_BYTES: usize = 28 * 1024 * 1024;
pub const MAX_EMOJI_ENTRIES: usize = 1000;
pub const MAX_EMOJI_BYTES: usize = 12 * 1024 * 1024;
pub const MAX_STICKER_ENTRIES: usize = 28;
pub const MAX_STICKER_BYTES: usize = 14 * 1024 * 1024;
pub(crate) const FAIL_BACKOFF_SECS: u64 = 10;
pub(crate) const MAX_FAILED_ENTRIES: usize = 512;

pub struct StickerFrames {
    pub frames: Vec<Arc<RenderImage>>,
    pub delay_ms: u32,
    /// Set when a 1-frame fallback was stored after a transient animation fetch error so the
    /// cache can automatically attempt an animated upgrade once the deadline elapses.
    pub retry_upgrade_at: Option<Instant>,
    /// Number of transient upgrade attempts already performed for this cached sticker entry.
    pub upgrade_attempts: u8,
}

pub(crate) type ReadyCb = Box<dyn FnOnce(String) + Send + 'static>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pool {
    Avatar,
    Media,
    LightboxHd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MediaCacheStats {
    pub avatar_entries: usize,
    pub avatar_bytes: usize,
    pub media_entries: usize,
    pub media_bytes: usize,
    pub lightbox_entries: usize,
    pub lightbox_bytes: usize,
    pub emoji_entries: usize,
    pub emoji_bytes: usize,
    pub sticker_entries: usize,
    pub sticker_bytes: usize,
    pub pending_drops: usize,
}

pub(crate) fn render_image_bytes(img: &RenderImage) -> usize {
    let mut total = 0usize;
    let mut i = 0usize;
    while let Some(b) = img.as_bytes(i) {
        total = total.saturating_add(b.len());
        i += 1;
    }
    total.max(4096)
}

pub(crate) fn sticker_frames_bytes(sf: &StickerFrames) -> usize {
    sf.frames
        .iter()
        .map(|f| render_image_bytes(f))
        .sum::<usize>()
        .max(4096)
}

pub(crate) struct LruPool {
    pub(crate) cap: usize,
    pub(crate) max_bytes: usize,
    pub(crate) cur_bytes: usize,
    pub(crate) entries: HashMap<String, (Arc<RenderImage>, usize, u64)>,
}

impl LruPool {
    pub(crate) fn new(cap: usize, max_bytes: usize) -> Self {
        Self {
            cap,
            max_bytes,
            cur_bytes: 0,
            entries: HashMap::new(),
        }
    }

    pub(crate) fn get(&mut self, key: &str, tick: u64) -> Option<Arc<RenderImage>> {
        if let Some((img, _, last)) = self.entries.get_mut(key) {
            *last = tick;
            return Some(img.clone());
        }
        None
    }

    pub(crate) fn insert(
        &mut self,
        key: String,
        img: Arc<RenderImage>,
        tick: u64,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) {
        let bytes = render_image_bytes(&img);
        if let Some((old_img, old_b, _)) = self.entries.insert(key, (img, bytes, tick)) {
            self.cur_bytes = self.cur_bytes.saturating_sub(old_b);
            dropped.push(old_img);
        }
        self.cur_bytes = self.cur_bytes.saturating_add(bytes);
        self.evict_over_limit(self.cap, self.max_bytes, dropped);
    }

    pub(crate) fn evict_over_limit(
        &mut self,
        max_entries: usize,
        max_bytes: usize,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) {
        if self.entries.len() <= max_entries && self.cur_bytes <= max_bytes {
            return;
        }
        let mut ages: Vec<(u64, String)> = self
            .entries
            .iter()
            .map(|(k, (_, _, t))| (*t, k.clone()))
            .collect();
        ages.sort_unstable_by_key(|(t, _)| *t);
        for (_, old_k) in ages {
            if (self.entries.len() <= max_entries && self.cur_bytes <= max_bytes)
                || self.entries.len() <= 1
            {
                break;
            }
            if let Some((old_img, old_b, _)) = self.entries.remove(&old_k) {
                self.cur_bytes = self.cur_bytes.saturating_sub(old_b);
                dropped.push(old_img);
            }
        }
    }

    pub(crate) fn clear(&mut self, dropped: &mut Vec<Arc<RenderImage>>) {
        for (_, (img, _, _)) in self.entries.drain() {
            dropped.push(img);
        }
        self.cur_bytes = 0;
    }

    pub(crate) fn remove_matching_src(&mut self, src: &str, dropped: &mut Vec<Arc<RenderImage>>) {
        if src.is_empty() {
            return;
        }
        let keys: Vec<String> = self
            .entries
            .keys()
            .filter(|k| *k == src || k.ends_with(&format!(":{src}")))
            .cloned()
            .collect();
        for k in keys {
            if let Some((img, bytes, _)) = self.entries.remove(&k) {
                self.cur_bytes = self.cur_bytes.saturating_sub(bytes);
                dropped.push(img);
            }
        }
    }
}

pub(crate) struct CacheInner {
    pub(crate) clear_gen: u64,
    pub(crate) avatars: LruPool,
    pub(crate) media: LruPool,
    pub(crate) lightbox_hd: LruPool,
    pub(crate) emojis: LruPool,
    pub(crate) stickers: HashMap<String, (Arc<StickerFrames>, usize, u64)>,
    pub(crate) stickers_bytes: usize,
    pub(crate) hover_gif: Option<(String, Arc<StickerFrames>)>,
    pub(crate) inflight: HashMap<String, Vec<ReadyCb>>,
    pub(crate) failed: HashMap<String, (Instant, u8)>,
}

impl CacheInner {
    pub(crate) fn new() -> Self {
        Self {
            clear_gen: 1,
            avatars: LruPool::new(MAX_AVATAR_ENTRIES, MAX_AVATAR_BYTES),
            media: LruPool::new(MAX_MEDIA_ENTRIES, MAX_MEDIA_BYTES),
            lightbox_hd: LruPool::new(MAX_LIGHTBOX_ENTRIES, MAX_LIGHTBOX_BYTES),
            emojis: LruPool::new(MAX_EMOJI_ENTRIES, MAX_EMOJI_BYTES),
            stickers: HashMap::new(),
            stickers_bytes: 0,
            hover_gif: None,
            inflight: HashMap::new(),
            failed: HashMap::new(),
        }
    }

    pub(crate) fn prune_expired_failures(&mut self) {
        self.failed
            .retain(|_, (ts, _)| ts.elapsed().as_secs() < FAIL_BACKOFF_SECS);
    }

    pub(crate) fn record_failure(&mut self, key: String, retries: u8) {
        self.prune_expired_failures();
        if !self.failed.contains_key(&key)
            && self.failed.len() >= MAX_FAILED_ENTRIES
            && let Some(oldest) = self
                .failed
                .iter()
                .min_by_key(|(_, (ts, _))| *ts)
                .map(|(k, _)| k.clone())
        {
            self.failed.remove(&oldest);
        }
        self.failed.insert(key, (Instant::now(), retries));
    }

    pub(crate) fn insert_sticker(
        &mut self,
        key: String,
        val: Arc<StickerFrames>,
        tick: u64,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) {
        let bytes = sticker_frames_bytes(&val);
        if let Some((old_sf, old_b, _)) = self.stickers.insert(key, (val, bytes, tick)) {
            self.stickers_bytes = self.stickers_bytes.saturating_sub(old_b);
            dropped.extend(old_sf.frames.iter().cloned());
        }
        self.stickers_bytes = self.stickers_bytes.saturating_add(bytes);
        self.evict_stickers(MAX_STICKER_ENTRIES, MAX_STICKER_BYTES, dropped);
    }

    pub(crate) fn evict_stickers(
        &mut self,
        max_entries: usize,
        max_bytes: usize,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) {
        if self.stickers.len() <= max_entries && self.stickers_bytes <= max_bytes {
            return;
        }
        let mut ages: Vec<(u64, String)> = self
            .stickers
            .iter()
            .map(|(k, (_, _, t))| (*t, k.clone()))
            .collect();
        ages.sort_unstable_by_key(|(t, _)| *t);
        for (_, old_k) in ages {
            if self.stickers.len() <= max_entries && self.stickers_bytes <= max_bytes {
                break;
            }
            if let Some((old_sf, old_b, _)) = self.stickers.remove(&old_k) {
                self.stickers_bytes = self.stickers_bytes.saturating_sub(old_b);
                dropped.extend(old_sf.frames.iter().cloned());
            }
        }
    }

    pub(crate) fn pool_mut(&mut self, pool: Pool) -> &mut LruPool {
        match pool {
            Pool::Avatar => &mut self.avatars,
            Pool::Media => &mut self.media,
            Pool::LightboxHd => &mut self.lightbox_hd,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_pool_limits_match_compact_m5_budgets() {
        assert_eq!(MAX_AVATAR_ENTRIES, 400);
        assert_eq!(MAX_AVATAR_BYTES, 20 * 1024 * 1024);
        assert_eq!(MAX_MEDIA_ENTRIES, 96);
        assert_eq!(MAX_MEDIA_BYTES, 28 * 1024 * 1024);
        assert_eq!(MAX_LIGHTBOX_ENTRIES, 2);
        assert_eq!(MAX_LIGHTBOX_BYTES, 28 * 1024 * 1024);
        assert_eq!(MAX_EMOJI_ENTRIES, 1000);
        assert_eq!(MAX_EMOJI_BYTES, 12 * 1024 * 1024);
        assert_eq!(MAX_STICKER_ENTRIES, 28);
        assert_eq!(MAX_STICKER_BYTES, 14 * 1024 * 1024);
        assert_eq!(crate::stores::MAX_DOC_CACHE_ENTRIES, 4);
        assert_eq!(crate::stores::MAX_DOC_CACHE_BYTES, 24 * 1024 * 1024);
    }
}
