//! Byte-budget GPU [`MediaCache`] stored as a GPUI [`Global`] with deferred `drop_image` hygiene.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{App, Global, RenderImage, Window};
use zalo_domain::model::media::MediaFailureKind;

pub use crate::media_cache_lanes::{
    AVATAR_FETCH_PERMITS, CHAT_MEDIA_FETCH_PERMITS, FetchLane, LIGHTBOX_HD_FETCH_PERMITS,
    lane_for_width,
};
use crate::media_cache_lanes::{FetchLanes, FinishPoolDecode};
use crate::media_decode::{
    canonical_media_key, decode_gif_hover_frames, decode_sticker_asset,
    decode_sticker_frames_from_bytes, fetch_local_file_bytes, fetch_raw_bytes, pool_for_width,
};
pub use crate::media_decode::{
    decode_base64, decode_bytes_to_render_image, decode_bytes_to_render_image_sized,
    decode_cropped_bytes_to_render_image, make_crop_key, make_key, make_mp4_poster_key,
    purge_allocator_memory, render_image_from_rgb24, render_image_from_rgba, rgba_to_bgra_in_place,
    tier_bucket,
};
use crate::media_pools::{CacheInner, FAIL_BACKOFF_SECS};
pub use crate::media_pools::{
    MAX_AVATAR_BYTES, MAX_AVATAR_ENTRIES, MAX_EMOJI_BYTES, MAX_EMOJI_ENTRIES, MAX_LIGHTBOX_BYTES,
    MAX_LIGHTBOX_ENTRIES, MAX_MEDIA_BYTES, MAX_MEDIA_ENTRIES, MAX_STICKER_BYTES,
    MAX_STICKER_ENTRIES, MediaCacheStats, Pool, StickerFrames,
};

pub(crate) const MAX_INFLIGHT_MEDIA_KEYS: usize = 256;

/// Instance-owned GPU image & sticker cache stored as a GPUI `Global`.
#[derive(Clone)]
pub struct MediaCache {
    pub(crate) inner: Arc<Mutex<CacheInner>>,
    pub(crate) pending_drops: Arc<Mutex<Vec<Arc<RenderImage>>>>,
    brand_mark_light_img: Arc<Mutex<Option<Option<Arc<RenderImage>>>>>,
    brand_mark_dark_img: Arc<Mutex<Option<Option<Arc<RenderImage>>>>>,
    pub(crate) tick: Arc<AtomicU64>,
    last_purge: Arc<Mutex<Instant>>,
    pub(crate) lanes: FetchLanes,
}

impl Global for MediaCache {}

impl Default for MediaCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MediaCache {
    pub fn new() -> Self {
        let initial_purge = Instant::now()
            .checked_sub(Duration::from_secs(30))
            .unwrap_or_else(Instant::now);
        Self {
            inner: Arc::new(Mutex::new(CacheInner::new())),
            pending_drops: Arc::new(Mutex::new(Vec::new())),
            brand_mark_light_img: Arc::new(Mutex::new(None)),
            brand_mark_dark_img: Arc::new(Mutex::new(None)),
            tick: Arc::new(AtomicU64::new(1)),
            last_purge: Arc::new(Mutex::new(initial_purge)),
            lanes: FetchLanes::new(),
        }
    }

    #[inline]
    pub(crate) fn next_tick(&self) -> u64 {
        self.tick.fetch_add(1, Ordering::Relaxed)
    }

    pub(crate) fn enqueue_drops_into(
        q: &Mutex<Vec<Arc<RenderImage>>>,
        imgs: Vec<Arc<RenderImage>>,
    ) {
        if imgs.is_empty() {
            return;
        }
        if let Ok(mut g) = q.lock() {
            g.extend(imgs);
        }
    }

    pub(crate) fn enqueue_drops(&self, imgs: Vec<Arc<RenderImage>>) {
        Self::enqueue_drops_into(&self.pending_drops, imgs);
    }

    pub(crate) fn enqueue_external_drops(&self, imgs: Vec<Arc<RenderImage>>) {
        self.enqueue_drops(imgs);
    }

    pub fn enqueue_external_drops_on_app(cx: &App, imgs: Vec<Arc<RenderImage>>) {
        if imgs.is_empty() {
            return;
        }
        if let Some(cache) = cx.try_global::<Self>() {
            cache.enqueue_external_drops(imgs);
        }
    }

    pub fn drain_pending_drops(&self) -> Vec<Arc<RenderImage>> {
        match self.pending_drops.lock() {
            Ok(mut g) if !g.is_empty() => std::mem::take(&mut *g),
            _ => Vec::new(),
        }
    }

    pub fn stats(&self) -> MediaCacheStats {
        let pending_drops = self.pending_drops.lock().map(|g| g.len()).unwrap_or(0);
        let Ok(g) = self.inner.lock() else {
            return MediaCacheStats {
                pending_drops,
                ..MediaCacheStats::default()
            };
        };
        MediaCacheStats {
            avatar_entries: g.avatars.entries.len(),
            avatar_bytes: g.avatars.cur_bytes,
            media_entries: g.media.entries.len(),
            media_bytes: g.media.cur_bytes,
            lightbox_entries: g.lightbox_hd.entries.len(),
            lightbox_bytes: g.lightbox_hd.cur_bytes,
            emoji_entries: g.emojis.entries.len(),
            emoji_bytes: g.emojis.cur_bytes,
            sticker_entries: g.stickers.len(),
            sticker_bytes: g.stickers_bytes,
            pending_drops,
        }
    }

    /// Release GPU Texture Atlas entries (`cx.drop_image`) for evicted images.
    pub fn flush_dropped_images_on_app(&self, cx: &mut App) -> usize {
        let batch = self.drain_pending_drops();
        let n = batch.len();
        for img in batch {
            cx.drop_image(img, None);
        }
        self.maybe_purge_memory(n);
        n
    }

    /// Release GPU Texture Atlas entries (`window.drop_image`) within a specific window.
    pub fn flush_dropped_images_in_window(&self, window: &mut Window, _cx: &mut App) -> usize {
        let batch = self.drain_pending_drops();
        let n = batch.len();
        for img in batch {
            let _ = window.drop_image(img);
        }
        self.maybe_purge_memory(n);
        n
    }

    fn maybe_purge_memory(&self, dropped_count: usize) {
        if dropped_count >= 4
            && let Ok(mut g) = self.last_purge.lock()
            && g.elapsed().as_secs() >= 10
        {
            *g = Instant::now();
            drop(g);
            purge_allocator_memory();
        }
    }

    pub fn flush_dropped_images(cx: &mut App) -> usize {
        let Some(cache) = cx.try_global::<Self>().cloned() else {
            return 0;
        };
        cache.flush_dropped_images_on_app(cx)
    }

    pub fn flush_window_drops(window: &mut Window, cx: &mut App) -> usize {
        let Some(cache) = cx.try_global::<Self>().cloned() else {
            return 0;
        };
        cache.flush_dropped_images_in_window(window, cx)
    }

    /// Immediately evict all HD Lightbox images from RAM and queue GPU texture atlas release.
    pub fn clear_lightbox_hd(&self) {
        let mut dropped = Vec::new();
        if let Ok(mut g) = self.inner.lock() {
            g.lightbox_hd.clear(&mut dropped);
        }
        self.enqueue_drops(dropped);
    }

    pub fn clear_lightbox_hd_on_app(cx: &App) {
        if let Some(cache) = cx.try_global::<Self>() {
            cache.clear_lightbox_hd();
        }
    }

    /// Selectively compact RAM when the app stays hidden in the system tray.
    pub fn trim_for_tray(&self) {
        let mut dropped = Vec::new();
        if let Ok(mut g) = self.inner.lock() {
            g.lightbox_hd.clear(&mut dropped);
            g.media.evict_over_limit(18, 12 * 1024 * 1024, &mut dropped);
            g.evict_stickers(12, 6 * 1024 * 1024, &mut dropped);
            g.avatars
                .evict_over_limit(180, 10 * 1024 * 1024, &mut dropped);
            g.emojis
                .evict_over_limit(320, 4 * 1024 * 1024, &mut dropped);
            if let Some((_, sf)) = g.hover_gif.take() {
                dropped.extend(sf.frames.iter().cloned());
            }
            g.prune_expired_failures();
        }
        self.enqueue_drops(dropped);
    }

    pub fn trim_for_tray_on_app(cx: &App) {
        if let Some(cache) = cx.try_global::<Self>() {
            cache.trim_for_tray();
        }
    }

    pub fn clear_cache(&self) {
        let mut dropped = Vec::new();
        if let Ok(mut g) = self.inner.lock() {
            g.clear_gen = g.clear_gen.wrapping_add(1);
            g.avatars.clear(&mut dropped);
            g.media.clear(&mut dropped);
            g.lightbox_hd.clear(&mut dropped);
            for (_, (sf, _, _)) in g.stickers.drain() {
                dropped.extend(sf.frames.iter().cloned());
            }
            g.stickers_bytes = 0;
            if let Some((_, sf)) = g.hover_gif.take() {
                dropped.extend(sf.frames.iter().cloned());
            }
            g.inflight.clear();
            g.failed.clear();
            g.failed_kinds.clear();
        }
        self.enqueue_drops(dropped);
    }

    pub fn clear_on_app(cx: &App) {
        if let Some(cache) = cx.try_global::<Self>() {
            cache.clear_cache();
        }
    }

    /// Evict all cached GPU entries matching `src` (across widths/rotations) and queue `drop_image`.
    pub fn evict_src(&self, src: &str) {
        let trimmed = src.trim();
        if trimmed.is_empty() {
            return;
        }
        let norm = canonical_media_key(trimmed);
        let mut dropped = Vec::new();
        if let Ok(mut g) = self.inner.lock() {
            g.avatars.remove_matching_src(trimmed, &mut dropped);
            g.media.remove_matching_src(trimmed, &mut dropped);
            g.lightbox_hd.remove_matching_src(trimmed, &mut dropped);
            g.clear_failures_matching(trimmed);
            if !norm.is_empty() && norm != trimmed {
                g.avatars.remove_matching_src(&norm, &mut dropped);
                g.media.remove_matching_src(&norm, &mut dropped);
                g.lightbox_hd.remove_matching_src(&norm, &mut dropped);
                g.clear_failures_matching(&norm);
            }
        }
        self.enqueue_drops(dropped);
    }

    pub fn evict_src_on_app(cx: &App, src: &str) {
        if let Some(cache) = cx.try_global::<Self>() {
            cache.evict_src(src);
        }
    }

    pub fn zaly_brand_mark(&self, is_dark: bool) -> Option<Arc<RenderImage>> {
        if is_dark {
            Self::cached_static_image(
                &self.brand_mark_dark_img,
                zaly_assets::branding::LOGO_MARK_DARK_PNG,
            )
        } else {
            Self::cached_static_image(
                &self.brand_mark_light_img,
                zaly_assets::branding::LOGO_MARK_LIGHT_PNG,
            )
        }
    }

    fn cached_static_image(
        slot_lock: &Mutex<Option<Option<Arc<RenderImage>>>>,
        bytes: &[u8],
    ) -> Option<Arc<RenderImage>> {
        let Ok(mut slot) = slot_lock.lock() else {
            return None;
        };
        if let Some(cached) = slot.as_ref() {
            return cached.clone();
        }
        let decoded = decode_bytes_to_render_image(bytes, 0);
        *slot = Some(decoded.clone());
        decoded
    }

    pub fn get_cached(&self, src: &str, width: u32, rotate_deg: u32) -> Option<Arc<RenderImage>> {
        if src.is_empty() {
            return None;
        }
        let key = make_key(src, width, rotate_deg);
        let pool = pool_for_width(width);
        let t = self.next_tick();
        if let Ok(mut g) = self.inner.lock() {
            return g.pool_mut(pool).get(&key, t);
        }
        None
    }

    pub(crate) fn request_image(
        &self,
        engine: Arc<zalo_engine::ZaloEngine>,
        src: String,
        width: u32,
        rotate_deg: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<RenderImage>> {
        self.request_image_inner(engine, false, src, width, rotate_deg, on_ready)
    }

    pub(crate) fn request_local_image(
        &self,
        engine: Arc<zalo_engine::ZaloEngine>,
        src: String,
        width: u32,
        rotate_deg: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<RenderImage>> {
        self.request_image_inner(engine, true, src, width, rotate_deg, on_ready)
    }

    fn request_image_inner(
        &self,
        engine: Arc<zalo_engine::ZaloEngine>,
        local_only: bool,
        src: String,
        width: u32,
        rotate_deg: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<RenderImage>> {
        if src.is_empty() {
            return None;
        }
        if let Some(hit) = self.get_cached(&src, width, rotate_deg) {
            return Some(hit);
        }
        let key = make_key(&src, width, rotate_deg);
        let pool = pool_for_width(width);
        let t = self.next_tick();
        let req_gen = {
            let mut g = self.inner.lock().ok()?;
            if let Some(hit) = g.pool_mut(pool).get(&key, t) {
                return Some(hit);
            }
            if g.is_failure_active(&key) {
                return None;
            }
            if let Some(waiters) = g.inflight.get_mut(&key) {
                if waiters.len() < 2 {
                    waiters.push(Box::new(on_ready));
                }
                return None;
            }
            if g.inflight.len() >= MAX_INFLIGHT_MEDIA_KEYS {
                return None;
            }
            g.inflight.insert(key.clone(), vec![Box::new(on_ready)]);
            g.clear_gen
        };

        let inner = Arc::clone(&self.inner);
        let pending_drops = Arc::clone(&self.pending_drops);
        let tick = Arc::clone(&self.tick);
        let sem = self.lanes.semaphore_for_width(width);
        let key_bg = key;
        crate::runtime::spawn_bg(async move {
            let Ok(_permit) = sem.acquire().await else {
                return;
            };
            let bytes_res = if local_only {
                fetch_local_file_bytes(&engine, &src).await
            } else {
                fetch_raw_bytes(&engine, &src, width).await
            };
            let (decoded, failure_kind) = match bytes_res {
                Ok(b) => {
                    let img = tokio::task::spawn_blocking(move || {
                        decode_bytes_to_render_image_sized(&b, width, rotate_deg)
                    })
                    .await
                    .ok()
                    .flatten();
                    if img.is_some() {
                        (img, None)
                    } else {
                        (None, Some(MediaFailureKind::Expired))
                    }
                }
                Err(kind) => (None, Some(kind)),
            };
            Self::finish_pool_decode(FinishPoolDecode {
                inner: &inner,
                pending_drops: &pending_drops,
                tick: &tick,
                pool,
                req_gen,
                key_bg,
                decoded,
                failure_kind,
            });
        });
        None
    }

    pub fn get_cached_emoji_cell(&self, pos: &str) -> Option<Arc<RenderImage>> {
        if pos.trim().is_empty() {
            return None;
        }
        let key = format!("emoji:{pos}");
        let t = self.next_tick();
        self.inner.lock().ok()?.emojis.get(&key, t)
    }

    pub(crate) fn request_emoji_cell(
        &self,
        engine: Arc<zalo_engine::ZaloEngine>,
        pos: String,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<RenderImage>> {
        if pos.trim().is_empty() {
            return None;
        }
        if let Some(hit) = self.get_cached_emoji_cell(&pos) {
            return Some(hit);
        }
        let key = format!("emoji:{pos}");
        let req_gen = {
            let mut g = self.inner.lock().ok()?;
            if let Some(hit) = g.emojis.get(&key, self.next_tick()) {
                return Some(hit);
            }
            if g.is_failure_active(&key) {
                return None;
            }
            if let Some(waiters) = g.inflight.get_mut(&key) {
                if waiters.len() < 2 {
                    waiters.push(Box::new(on_ready));
                }
                return None;
            }
            if g.inflight.len() >= MAX_INFLIGHT_MEDIA_KEYS {
                return None;
            }
            g.inflight.insert(key.clone(), vec![Box::new(on_ready)]);
            g.clear_gen
        };
        let inner = Arc::clone(&self.inner);
        let pending_drops = Arc::clone(&self.pending_drops);
        let tick = Arc::clone(&self.tick);
        let sem = self.lanes.semaphore(FetchLane::Avatar);
        let key_bg = key;
        crate::runtime::spawn_bg(async move {
            let Ok(_permit) = sem.acquire().await else {
                return;
            };
            let decoded = tokio::task::spawn_blocking(move || {
                let png = engine.stickers().emoji_cell_png_for_pos(&pos)?;
                decode_bytes_to_render_image_sized(&png, 48, 0)
            })
            .await
            .ok()
            .flatten();
            let mut dropped = Vec::new();
            let waiters = if let Ok(mut g) = inner.lock() {
                let ws_opt = g.inflight.remove(&key_bg);
                if g.clear_gen != req_gen || ws_opt.is_none() {
                    if let Some(img) = decoded {
                        dropped.push(img);
                    }
                    Vec::new()
                } else {
                    if let Some(img) = decoded {
                        g.clear_failure_key(&key_bg);
                        let next_t = tick.fetch_add(1, Ordering::Relaxed);
                        g.emojis.insert(key_bg.clone(), img, next_t, &mut dropped);
                    } else {
                        let retries = g
                            .failed
                            .get(&key_bg)
                            .map(|(_, n)| *n)
                            .unwrap_or(0)
                            .saturating_add(1);
                        g.record_failure(key_bg.clone(), retries);
                    }
                    ws_opt.unwrap_or_default()
                }
            } else {
                if let Some(img) = decoded {
                    dropped.push(img);
                }
                Vec::new()
            };
            Self::enqueue_drops_into(&pending_drops, dropped);
            for cb in waiters {
                cb(key_bg.clone());
            }
        });
        None
    }

    /// Decode individual frames of only the single hovered GIF.
    pub(crate) fn request_gif_hover_frames(
        &self,
        engine: Arc<zalo_engine::ZaloEngine>,
        src: String,
        target_w: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<StickerFrames>> {
        if src.trim().is_empty() {
            return None;
        }
        let key = format!("gifhover:{target_w}:{src}");
        let req_gen = {
            let mut g = self.inner.lock().ok()?;
            if let Some((ref k, ref sf)) = g.hover_gif
                && k == &key
            {
                return Some(sf.clone());
            }
            if g.is_failure_active(&key) {
                return None;
            }
            if let Some(waiters) = g.inflight.get_mut(&key) {
                if waiters.len() < 2 {
                    waiters.push(Box::new(on_ready));
                }
                return None;
            }
            if g.inflight.len() >= MAX_INFLIGHT_MEDIA_KEYS {
                return None;
            }
            g.inflight.insert(key.clone(), vec![Box::new(on_ready)]);
            g.clear_gen
        };
        let inner = Arc::clone(&self.inner);
        let pending_drops = Arc::clone(&self.pending_drops);
        let sem = self.lanes.semaphore(FetchLane::ChatMedia);
        let key_bg = key;
        crate::runtime::spawn_bg(async move {
            let Ok(_permit) = sem.acquire().await else {
                return;
            };
            let (decoded, failure_kind) = match fetch_raw_bytes(&engine, &src, target_w).await {
                Ok(b) => {
                    let sf =
                        tokio::task::spawn_blocking(move || decode_gif_hover_frames(&b, target_w))
                            .await
                            .ok()
                            .flatten();
                    (sf, None)
                }
                Err(kind) => (None, Some(kind)),
            };
            let mut dropped = Vec::new();
            let waiters = if let Ok(mut g) = inner.lock() {
                let ws_opt = g.inflight.remove(&key_bg);
                if g.clear_gen != req_gen || ws_opt.is_none() {
                    if let Some(sf) = decoded {
                        dropped.extend(sf.frames.iter().cloned());
                    }
                    Vec::new()
                } else {
                    if let Some(sf) = decoded {
                        g.clear_failure_key(&key_bg);
                        if let Some((_, old_sf)) = g.hover_gif.replace((key_bg.clone(), sf)) {
                            dropped.extend(old_sf.frames.iter().cloned());
                        }
                    } else {
                        g.record_failure_kind(
                            key_bg.clone(),
                            1,
                            failure_kind.unwrap_or(MediaFailureKind::Transient),
                        );
                    }
                    ws_opt.unwrap_or_default()
                }
            } else {
                if let Some(sf) = decoded {
                    dropped.extend(sf.frames.iter().cloned());
                }
                Vec::new()
            };
            Self::enqueue_drops_into(&pending_drops, dropped);
            for cb in waiters {
                cb(key_bg.clone());
            }
        });
        None
    }

    pub fn clear_gif_hover_frames(&self) {
        let mut dropped = Vec::new();
        if let Ok(mut g) = self.inner.lock()
            && let Some((_, sf)) = g.hover_gif.take()
        {
            dropped.extend(sf.frames.iter().cloned());
        }
        self.enqueue_drops(dropped);
    }

    pub fn get_cached_sticker_frames(
        &self,
        sticker_id: i64,
        size: u32,
    ) -> Option<Arc<StickerFrames>> {
        if sticker_id <= 0 {
            return None;
        }
        let key = format!("sticker-frames:{sticker_id}:{size}");
        let t = self.next_tick();
        let mut g = self.inner.lock().ok()?;
        if let Some((sf, _, last)) = g.stickers.get_mut(&key) {
            *last = t;
            return Some(sf.clone());
        }
        None
    }

    pub(crate) fn request_sticker_frames(
        &self,
        engine: Arc<zalo_engine::ZaloEngine>,
        sticker_id: i64,
        size: u32,
        hint: zalo_domain::model::sticker::StickerFetchHint,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<StickerFrames>> {
        if sticker_id <= 0 {
            return None;
        }
        let key = format!("sticker-frames:{sticker_id}:{size}");
        let t = self.next_tick();
        let mut cached_fallback: Option<Arc<StickerFrames>> = None;
        let req_gen = {
            let mut g = self.inner.lock().ok()?;
            let cached_hit = if let Some((hit, _, last)) = g.stickers.get_mut(&key) {
                *last = t;
                Some(hit.clone())
            } else {
                None
            };
            if let Some(hit) = cached_hit {
                let needs_upgrade = hit.retry_upgrade_at.is_some_and(|at| Instant::now() >= at);
                if !needs_upgrade
                    || g.inflight.contains_key(&key)
                    || g.inflight.len() >= MAX_INFLIGHT_MEDIA_KEYS
                {
                    return Some(hit);
                }
                cached_fallback = Some(hit);
            } else {
                if let Some((ts, retries)) = g.failed.get(&key) {
                    let wait_secs = if *retries >= 2 { FAIL_BACKOFF_SECS } else { 2 };
                    if ts.elapsed().as_secs() < wait_secs {
                        return None;
                    }
                }
                if let Some(waiters) = g.inflight.get_mut(&key) {
                    if waiters.len() < 4 {
                        waiters.push(Box::new(on_ready));
                    }
                    return None;
                }
                if g.inflight.len() >= MAX_INFLIGHT_MEDIA_KEYS {
                    return None;
                }
            }
            g.inflight.insert(key.clone(), vec![Box::new(on_ready)]);
            g.clear_gen
        };
        let inner = Arc::clone(&self.inner);
        let pending_drops = Arc::clone(&self.pending_drops);
        let tick = Arc::clone(&self.tick);
        let sem = self.lanes.semaphore(FetchLane::ChatMedia);
        let key_bg = key;
        let prev_upgrade_attempts = cached_fallback.as_ref().map(|sf| sf.upgrade_attempts);
        let was_upgrade = prev_upgrade_attempts.is_some();
        crate::runtime::spawn_bg(async move {
            const MAX_STICKER_UPGRADE_ATTEMPTS: u8 = 2;
            let Ok(_permit) = sem.acquire().await else {
                return;
            };
            let asset = engine
                .stickers()
                .fetch_sticker_asset(sticker_id, size, &hint)
                .await;
            let decoded: Option<Arc<StickerFrames>> = match asset {
                Some(a) => tokio::task::spawn_blocking(move || decode_sticker_asset(a))
                    .await
                    .ok()
                    .flatten(),
                None => None,
            };
            let mut dropped = Vec::new();
            let (waiters, retry_needed) = if let Ok(mut g) = inner.lock() {
                let ws_opt = g.inflight.remove(&key_bg);
                if g.clear_gen != req_gen || ws_opt.is_none() {
                    if let Some(sf) = decoded {
                        dropped.extend(sf.frames.iter().cloned());
                    }
                    (Vec::new(), false)
                } else if let Some(mut sf) = decoded {
                    if sf.frames.len() <= 1 && sf.retry_upgrade_at.is_some() {
                        let next_attempts =
                            prev_upgrade_attempts.map_or(0, |n| n.saturating_add(1));
                        let next_deadline = if next_attempts >= MAX_STICKER_UPGRADE_ATTEMPTS {
                            None
                        } else {
                            let backoff_secs = if next_attempts == 0 { 15 } else { 60 };
                            Some(Instant::now() + Duration::from_secs(backoff_secs))
                        };
                        sf = Arc::new(StickerFrames {
                            frames: sf.frames.clone(),
                            delay_ms: sf.delay_ms,
                            retry_upgrade_at: next_deadline,
                            upgrade_attempts: next_attempts,
                        });
                    }
                    g.clear_failure_key(&key_bg);
                    let next_t = tick.fetch_add(1, Ordering::Relaxed);
                    g.insert_sticker(key_bg.clone(), sf, next_t, &mut dropped);
                    (ws_opt.unwrap_or_default(), false)
                } else if was_upgrade {
                    // Preserve the visible 1-frame fallback and stop upgrading after the cap.
                    let next_attempts = prev_upgrade_attempts.unwrap_or(0).saturating_add(1);
                    let next_deadline = if next_attempts >= MAX_STICKER_UPGRADE_ATTEMPTS {
                        None
                    } else {
                        Some(Instant::now() + Duration::from_secs(60))
                    };
                    if let Some((cur, _, _)) = g.stickers.get_mut(&key_bg) {
                        *cur = Arc::new(StickerFrames {
                            frames: cur.frames.clone(),
                            delay_ms: cur.delay_ms,
                            retry_upgrade_at: next_deadline,
                            upgrade_attempts: next_attempts,
                        });
                    }
                    (ws_opt.unwrap_or_default(), false)
                } else {
                    let retries = g.failed.get(&key_bg).map(|(_, n)| *n).unwrap_or(0);
                    let next_r = retries.saturating_add(1);
                    g.record_failure(key_bg.clone(), next_r);
                    (ws_opt.unwrap_or_default(), next_r <= 2)
                }
            } else {
                if let Some(sf) = decoded {
                    dropped.extend(sf.frames.iter().cloned());
                }
                (Vec::new(), false)
            };
            Self::enqueue_drops_into(&pending_drops, dropped);
            if retry_needed {
                tokio::time::sleep(Duration::from_millis(2200)).await;
            }
            for cb in waiters {
                cb(key_bg.clone());
            }
        });
        cached_fallback
    }

    pub fn get_cached_sticker_frames_by_url(
        &self,
        url: &str,
        size: u32,
    ) -> Option<Arc<StickerFrames>> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return None;
        }
        let key = format!("sticker-url:{size}:{trimmed}");
        let t = self.next_tick();
        let mut g = self.inner.lock().ok()?;
        if let Some((sf, _, last)) = g.stickers.get_mut(&key) {
            *last = t;
            return Some(sf.clone());
        }
        None
    }

    pub(crate) fn request_sticker_frames_by_url(
        &self,
        engine: Arc<zalo_engine::ZaloEngine>,
        url: String,
        size: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<StickerFrames>> {
        let trimmed = url.trim().to_string();
        if trimmed.is_empty() {
            return None;
        }
        let key = format!("sticker-url:{size}:{trimmed}");
        let t = self.next_tick();
        let req_gen = {
            let mut g = self.inner.lock().ok()?;
            if let Some((hit, _, last)) = g.stickers.get_mut(&key) {
                *last = t;
                return Some(hit.clone());
            }
            if let Some((ts, retries)) = g.failed.get(&key) {
                let wait_secs = if *retries >= 2 { FAIL_BACKOFF_SECS } else { 2 };
                if ts.elapsed().as_secs() < wait_secs {
                    return None;
                }
            }
            if let Some(waiters) = g.inflight.get_mut(&key) {
                if waiters.len() < 4 {
                    waiters.push(Box::new(on_ready));
                }
                return None;
            }
            if g.inflight.len() >= MAX_INFLIGHT_MEDIA_KEYS {
                return None;
            }
            g.inflight.insert(key.clone(), vec![Box::new(on_ready)]);
            g.clear_gen
        };
        let inner = Arc::clone(&self.inner);
        let pending_drops = Arc::clone(&self.pending_drops);
        let tick = Arc::clone(&self.tick);
        let sem = self.lanes.semaphore(FetchLane::ChatMedia);
        let key_bg = key;
        crate::runtime::spawn_bg(async move {
            let Ok(_permit) = sem.acquire().await else {
                return;
            };
            let decoded: Option<Arc<StickerFrames>> =
                match fetch_raw_bytes(&engine, &trimmed, size).await {
                    Ok(bytes) => tokio::task::spawn_blocking(move || {
                        decode_sticker_frames_from_bytes(&bytes)
                    })
                    .await
                    .ok()
                    .flatten(),
                    Err(_) => None,
                };
            let mut dropped = Vec::new();
            let waiters = if let Ok(mut g) = inner.lock() {
                let ws_opt = g.inflight.remove(&key_bg);
                if g.clear_gen != req_gen || ws_opt.is_none() {
                    if let Some(sf) = decoded {
                        dropped.extend(sf.frames.iter().cloned());
                    }
                    Vec::new()
                } else if let Some(sf) = decoded {
                    g.clear_failure_key(&key_bg);
                    let next_t = tick.fetch_add(1, Ordering::Relaxed);
                    g.insert_sticker(key_bg.clone(), sf, next_t, &mut dropped);
                    ws_opt.unwrap_or_default()
                } else {
                    let retries = g.failed.get(&key_bg).map(|(_, n)| *n).unwrap_or(0);
                    g.record_failure(key_bg.clone(), retries.saturating_add(1));
                    ws_opt.unwrap_or_default()
                }
            } else {
                if let Some(sf) = decoded {
                    dropped.extend(sf.frames.iter().cloned());
                }
                Vec::new()
            };
            Self::enqueue_drops_into(&pending_drops, dropped);
            for cb in waiters {
                cb(key_bg.clone());
            }
        });
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zaly_brand_mark_decodes_and_caches_light_and_dark_variants() {
        let cache = MediaCache::new();
        let light = cache.zaly_brand_mark(false).expect("decode light mark");
        let dark = cache.zaly_brand_mark(true).expect("decode dark mark");
        assert!(!Arc::ptr_eq(&light, &dark));
        assert!(Arc::ptr_eq(
            &light,
            &cache.zaly_brand_mark(false).expect("cached light mark")
        ));
        assert!(Arc::ptr_eq(
            &dark,
            &cache.zaly_brand_mark(true).expect("cached dark mark")
        ));
    }

    #[test]
    fn get_cached_does_not_synchronously_decode_data_uri() {
        let cache = MediaCache::new();
        // 1x1 PNG base64
        let data_uri = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        assert!(cache.get_cached(data_uri, 64, 0).is_none());
        assert_eq!(cache.stats().avatar_entries, 0);
    }

    #[test]
    fn failed_map_is_bounded_and_clear_cache_bumps_generation() {
        let cache = MediaCache::new();
        let initial_gen = cache.inner.lock().unwrap().clear_gen;
        {
            let mut g = cache.inner.lock().unwrap();
            for i in 0..(crate::media_pools::MAX_FAILED_ENTRIES + 25) {
                g.record_failure(format!("bad-{i}"), 1);
            }
            assert!(g.failed.len() <= crate::media_pools::MAX_FAILED_ENTRIES);
        }
        cache.clear_cache();
        let next_gen = cache.inner.lock().unwrap().clear_gen;
        assert_eq!(next_gen, initial_gen + 1);
        assert!(cache.inner.lock().unwrap().failed.is_empty());
        assert!(cache.inner.lock().unwrap().failed_kinds.is_empty());
    }
}
