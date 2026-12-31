//! Byte-budget LRU pool internals and statistics for [`crate::media_cache::MediaCache`].

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use gpui::RenderImage;
use zalo_domain::model::media::MediaFailureKind;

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
    pub(crate) album_bytes: usize,
    pub(crate) entries: HashMap<String, (Arc<RenderImage>, usize, u64)>,
}

impl LruPool {
    pub(crate) fn new(cap: usize, max_bytes: usize) -> Self {
        Self {
            cap,
            max_bytes,
            cur_bytes: 0,
            album_bytes: 0,
            entries: HashMap::new(),
        }
    }

    #[inline]
    pub(crate) fn is_album_crop_key(key: &str) -> bool {
        key.starts_with("crop:")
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
        let is_crop = Self::is_album_crop_key(&key);
        let keep_key = if is_crop { Some(key.clone()) } else { None };
        if let Some((old_img, old_b, _)) = self.entries.insert(key, (img, bytes, tick)) {
            self.cur_bytes = self.cur_bytes.saturating_sub(old_b);
            if is_crop {
                self.album_bytes = self.album_bytes.saturating_sub(old_b);
            }
            dropped.push(old_img);
        }
        self.cur_bytes = self.cur_bytes.saturating_add(bytes);
        if is_crop {
            self.album_bytes = self.album_bytes.saturating_add(bytes);
            self.evict_album_over_limit(self.max_bytes / 2, keep_key.as_deref(), dropped);
        }
        self.evict_over_limit(self.cap, self.max_bytes, dropped);
    }

    pub(crate) fn evict_album_over_limit(
        &mut self,
        album_cap: usize,
        keep_key: Option<&str>,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) {
        if self.album_bytes <= album_cap {
            return;
        }
        let mut crop_ages: Vec<(u64, String)> = self
            .entries
            .iter()
            .filter(|(k, _)| Self::is_album_crop_key(k) && keep_key != Some(k.as_str()))
            .map(|(k, (_, _, t))| (*t, k.clone()))
            .collect();
        crop_ages.sort_unstable_by_key(|(t, _)| *t);
        for (_, old_k) in crop_ages {
            if self.album_bytes <= album_cap {
                break;
            }
            if let Some((old_img, old_b, _)) = self.entries.remove(&old_k) {
                self.cur_bytes = self.cur_bytes.saturating_sub(old_b);
                self.album_bytes = self.album_bytes.saturating_sub(old_b);
                dropped.push(old_img);
            }
        }
    }

    pub(crate) fn evict_over_limit(
        &mut self,
        max_entries: usize,
        max_bytes: usize,
        dropped: &mut Vec<Arc<RenderImage>>,
    ) {
        let album_cap = max_bytes / 2;
        if self.album_bytes > album_cap {
            self.evict_album_over_limit(album_cap, None, dropped);
        }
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
                if Self::is_album_crop_key(&old_k) {
                    self.album_bytes = self.album_bytes.saturating_sub(old_b);
                }
                dropped.push(old_img);
            }
        }
    }

    pub(crate) fn clear(&mut self, dropped: &mut Vec<Arc<RenderImage>>) {
        for (_, (img, _, _)) in self.entries.drain() {
            dropped.push(img);
        }
        self.cur_bytes = 0;
        self.album_bytes = 0;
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
                if Self::is_album_crop_key(&k) {
                    self.album_bytes = self.album_bytes.saturating_sub(bytes);
                }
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
    pub(crate) failed_kinds: HashMap<String, MediaFailureKind>,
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
            failed_kinds: HashMap::new(),
        }
    }

    pub(crate) fn prune_expired_failures(&mut self) {
        let kinds = &self.failed_kinds;
        self.failed.retain(|k, (ts, _)| {
            kinds.get(k) == Some(&MediaFailureKind::Expired)
                || ts.elapsed().as_secs() < FAIL_BACKOFF_SECS
        });
        let failed = &self.failed;
        self.failed_kinds.retain(|k, _| failed.contains_key(k));
    }

    pub(crate) fn record_failure(&mut self, key: String, retries: u8) {
        self.record_failure_kind(key, retries, MediaFailureKind::Transient);
    }

    pub(crate) fn record_failure_kind(&mut self, key: String, retries: u8, kind: MediaFailureKind) {
        self.prune_expired_failures();
        if !self.failed.contains_key(&key) && self.failed.len() >= MAX_FAILED_ENTRIES {
            let oldest_transient = self
                .failed
                .iter()
                .filter(|(k, _)| self.failed_kinds.get(*k) != Some(&MediaFailureKind::Expired))
                .min_by_key(|(_, (ts, _))| *ts)
                .map(|(k, _)| k.clone());
            let evict_key = oldest_transient.or_else(|| {
                self.failed
                    .iter()
                    .min_by_key(|(_, (ts, _))| *ts)
                    .map(|(k, _)| k.clone())
            });
            if let Some(oldest) = evict_key {
                self.failed.remove(&oldest);
                self.failed_kinds.remove(&oldest);
            }
        }
        self.failed.insert(key.clone(), (Instant::now(), retries));
        self.failed_kinds.insert(key, kind);
    }

    pub(crate) fn is_failure_active(&self, key: &str) -> bool {
        if self.failed_kinds.get(key) == Some(&MediaFailureKind::Expired) {
            return true;
        }
        self.failed
            .get(key)
            .is_some_and(|(ts, _)| ts.elapsed().as_secs() < FAIL_BACKOFF_SECS)
    }

    pub(crate) fn active_failure_kind(&self, key: &str) -> Option<MediaFailureKind> {
        match self.failed_kinds.get(key).copied() {
            Some(MediaFailureKind::Expired) => Some(MediaFailureKind::Expired),
            Some(MediaFailureKind::Transient) => self
                .failed
                .get(key)
                .filter(|(ts, _)| ts.elapsed().as_secs() < FAIL_BACKOFF_SECS)
                .map(|_| MediaFailureKind::Transient),
            None => None,
        }
    }

    pub(crate) fn clear_failure_key(&mut self, key: &str) {
        self.failed.remove(key);
        self.failed_kinds.remove(key);
    }

    pub(crate) fn clear_failures_matching(&mut self, suffix: &str) {
        if suffix.is_empty() {
            return;
        }
        self.failed
            .retain(|k, _| k != suffix && !k.ends_with(&format!(":{suffix}")));
        let failed = &self.failed;
        self.failed_kinds.retain(|k, _| failed.contains_key(k));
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

    fn dummy_img(w: u32, h: u32) -> Arc<RenderImage> {
        let rgba = vec![255u8; (w as usize) * (h as usize) * 4];
        crate::media_decode::render_image_from_rgba(w, h, rgba).expect("dummy render image")
    }

    #[test]
    fn lru_pool_album_bytes_tracks_all_mutations_and_caps_at_half_budget() {
        // 1 MiB total budget -> 512 KiB album cap.
        let mut pool = LruPool::new(64, 1024 * 1024);
        let mut dropped = Vec::new();
        // Each 256x256 RGBA frame is 262,144 bytes (256 KiB).
        pool.insert(
            "crop:0:256x256:a".into(),
            dummy_img(256, 256),
            1,
            &mut dropped,
        );
        assert_eq!(pool.album_bytes, 262_144);
        assert_eq!(pool.cur_bytes, 262_144);

        // Overwrite existing crop key with a 128x128 (64 KiB) image.
        pool.insert(
            "crop:0:256x256:a".into(),
            dummy_img(128, 128),
            2,
            &mut dropped,
        );
        assert_eq!(pool.album_bytes, 65_536);
        assert_eq!(pool.cur_bytes, 65_536);

        // Insert a regular (non-crop) media item -> album_bytes stays unchanged.
        pool.insert("0:w512:reg1".into(), dummy_img(256, 256), 3, &mut dropped);
        assert_eq!(pool.album_bytes, 65_536);
        assert_eq!(pool.cur_bytes, 65_536 + 262_144);

        // Insert two more 256 KiB crops -> exceeds 512 KiB album cap so oldest crop is evicted first,
        // while regular item stays cached!
        pool.insert(
            "crop:0:256x256:b".into(),
            dummy_img(256, 256),
            4,
            &mut dropped,
        );
        pool.insert(
            "crop:0:256x256:c".into(),
            dummy_img(256, 256),
            5,
            &mut dropped,
        );
        assert!(pool.album_bytes <= pool.max_bytes / 2);
        assert!(pool.entries.contains_key("0:w512:reg1"));
        assert!(!pool.entries.contains_key("crop:0:256x256:a"));

        // remove_matching_src subtracts removed crop bytes cleanly.
        pool.remove_matching_src("b", &mut dropped);
        assert_eq!(pool.album_bytes, 262_144);

        // evict_over_limit with tighter budget updates album_bytes accurately.
        pool.evict_over_limit(64, 300_000, &mut dropped);
        assert!(pool.album_bytes <= 150_000);
        assert!(pool.cur_bytes <= 300_000);

        // clear resets album_bytes and cur_bytes to 0.
        pool.clear(&mut dropped);
        assert_eq!(pool.album_bytes, 0);
        assert_eq!(pool.cur_bytes, 0);
    }

    #[test]
    fn mixed_20_photo_album_stays_within_half_media_budget() {
        let mut pool = LruPool::new(MAX_MEDIA_ENTRIES, MAX_MEDIA_BYTES);
        let mut dropped = Vec::new();
        // Mix standalone chat photos and 20 cropped album tiles (each 512x512 = 1 MiB).
        pool.insert(
            "0:w960:standalone".into(),
            dummy_img(512, 512),
            1,
            &mut dropped,
        );
        for i in 0..20 {
            pool.insert(
                format!("crop:0:512x512:img-{i}"),
                dummy_img(512, 512),
                i as u64 + 2,
                &mut dropped,
            );
            assert!(pool.album_bytes <= MAX_MEDIA_BYTES / 2);
            assert!(pool.cur_bytes <= MAX_MEDIA_BYTES);
        }
        assert!(pool.entries.contains_key("0:w960:standalone"));
    }

    #[test]
    fn cache_inner_distinguishes_expired_session_poison_from_transient_backoff() {
        let mut inner = CacheInner::new();
        inner.record_failure_kind("k-exp".into(), 1, MediaFailureKind::Expired);
        inner.record_failure_kind("k-tr".into(), 1, MediaFailureKind::Transient);
        assert_eq!(
            inner.active_failure_kind("k-exp"),
            Some(MediaFailureKind::Expired)
        );
        assert_eq!(
            inner.active_failure_kind("k-tr"),
            Some(MediaFailureKind::Transient)
        );
        assert!(inner.is_failure_active("k-exp"));
        assert!(inner.is_failure_active("k-tr"));

        // Backdate both timestamps beyond FAIL_BACKOFF_SECS.
        let stale = Instant::now() - std::time::Duration::from_secs(FAIL_BACKOFF_SECS + 5);
        inner.failed.get_mut("k-exp").unwrap().0 = stale;
        inner.failed.get_mut("k-tr").unwrap().0 = stale;

        inner.prune_expired_failures();
        // Expired persists across prune and remains active; Transient expires and is retryable.
        assert!(inner.is_failure_active("k-exp"));
        assert_eq!(
            inner.active_failure_kind("k-exp"),
            Some(MediaFailureKind::Expired)
        );
        assert!(!inner.is_failure_active("k-tr"));
        assert_eq!(inner.active_failure_kind("k-tr"), None);
    }
}
