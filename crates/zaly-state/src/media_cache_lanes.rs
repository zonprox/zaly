//! 3-lane media fetch scheduler, album crop requests, `.mp4` poster requests, and failure tracking.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui::RenderImage;
use zalo_domain::model::media::MediaFailureKind;

use crate::media_cache::{MAX_INFLIGHT_MEDIA_KEYS, MediaCache};
use crate::media_decode::{
    canonical_media_key, decode_bytes_to_render_image_sized, decode_cropped_bytes_to_render_image,
    fetch_local_file_bytes, fetch_raw_bytes, make_crop_key, make_key, make_mp4_poster_key,
};
use crate::media_pools::Pool;

pub const AVATAR_FETCH_PERMITS: usize = 6;
pub const CHAT_MEDIA_FETCH_PERMITS: usize = 8;
pub const LIGHTBOX_HD_FETCH_PERMITS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FetchLane {
    Avatar,
    ChatMedia,
    LightboxHd,
}

#[inline]
pub const fn lane_for_width(width: u32) -> FetchLane {
    if width == 0 {
        FetchLane::LightboxHd
    } else if width <= 160 {
        FetchLane::Avatar
    } else {
        FetchLane::ChatMedia
    }
}

/// Three isolated semaphore lanes preventing avatar/emoji bursts or album grids from starving
/// Lightbox HD opens or standalone chat previews.
#[derive(Clone)]
pub(crate) struct FetchLanes {
    pub(crate) avatar_sem: Arc<tokio::sync::Semaphore>,
    pub(crate) chat_media_sem: Arc<tokio::sync::Semaphore>,
    pub(crate) lightbox_hd_sem: Arc<tokio::sync::Semaphore>,
}

impl FetchLanes {
    pub(crate) fn new() -> Self {
        Self {
            avatar_sem: Arc::new(tokio::sync::Semaphore::new(AVATAR_FETCH_PERMITS)),
            chat_media_sem: Arc::new(tokio::sync::Semaphore::new(CHAT_MEDIA_FETCH_PERMITS)),
            lightbox_hd_sem: Arc::new(tokio::sync::Semaphore::new(LIGHTBOX_HD_FETCH_PERMITS)),
        }
    }

    pub(crate) fn semaphore(&self, lane: FetchLane) -> Arc<tokio::sync::Semaphore> {
        match lane {
            FetchLane::Avatar => Arc::clone(&self.avatar_sem),
            FetchLane::ChatMedia => Arc::clone(&self.chat_media_sem),
            FetchLane::LightboxHd => Arc::clone(&self.lightbox_hd_sem),
        }
    }

    pub(crate) fn semaphore_for_width(&self, width: u32) -> Arc<tokio::sync::Semaphore> {
        self.semaphore(lane_for_width(width))
    }
}

pub(crate) struct FinishPoolDecode<'a> {
    pub(crate) inner: &'a std::sync::Mutex<crate::media_pools::CacheInner>,
    pub(crate) pending_drops: &'a std::sync::Mutex<Vec<Arc<RenderImage>>>,
    pub(crate) tick: &'a std::sync::atomic::AtomicU64,
    pub(crate) pool: Pool,
    pub(crate) req_gen: u64,
    pub(crate) key_bg: String,
    pub(crate) decoded: Option<Arc<RenderImage>>,
    pub(crate) failure_kind: Option<MediaFailureKind>,
}

impl MediaCache {
    /// Return the active failure classification (`Expired` or `Transient`) for `(src, width, rot)`.
    pub fn failure_kind_of(
        &self,
        src: &str,
        width: u32,
        rotate_deg: u32,
    ) -> Option<MediaFailureKind> {
        let trimmed = src.trim();
        if trimmed.is_empty() {
            return None;
        }
        let key = make_key(trimmed, width, rotate_deg);
        let g = self.inner.lock().ok()?;
        if g.inflight.contains_key(&key) {
            return None;
        }
        g.active_failure_kind(&key)
    }

    /// Return the active failure classification for a cropped album tile.
    pub fn failure_kind_of_cropped(
        &self,
        src: &str,
        target_w: u32,
        target_h: u32,
        rotate_deg: u32,
    ) -> Option<MediaFailureKind> {
        let trimmed = src.trim();
        if trimmed.is_empty() {
            return None;
        }
        let key = make_crop_key(trimmed, target_w, target_h, rotate_deg);
        let g = self.inner.lock().ok()?;
        if g.inflight.contains_key(&key) {
            return None;
        }
        g.active_failure_kind(&key)
    }

    /// Return the active failure classification for a local `.mp4` poster extraction.
    pub fn failure_kind_of_mp4_poster(
        &self,
        local_path: &str,
        target_w: u32,
    ) -> Option<MediaFailureKind> {
        let trimmed = local_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let key = make_mp4_poster_key(trimmed, target_w);
        let g = self.inner.lock().ok()?;
        if g.inflight.contains_key(&key) {
            return None;
        }
        g.active_failure_kind(&key)
    }

    /// Clear recorded failure state matching `src` so a subsequent render retries immediately.
    pub fn retry_failed_src(&self, src: &str) {
        let trimmed = src.trim();
        if trimmed.is_empty() {
            return;
        }
        let norm = canonical_media_key(trimmed);
        if let Ok(mut g) = self.inner.lock() {
            g.clear_failures_matching(trimmed);
            if !norm.is_empty() && norm != trimmed {
                g.clear_failures_matching(&norm);
            }
        }
    }

    pub fn retry_failed_src_on_app(cx: &gpui::App, src: &str) {
        if let Some(cache) = cx.try_global::<Self>() {
            cache.retry_failed_src(src);
        }
    }

    pub fn get_cached_cropped(
        &self,
        src: &str,
        target_w: u32,
        target_h: u32,
        rotate_deg: u32,
    ) -> Option<Arc<RenderImage>> {
        let trimmed = src.trim();
        if trimmed.is_empty() {
            return None;
        }
        let key = make_crop_key(trimmed, target_w, target_h, rotate_deg);
        let t = self.next_tick();
        self.inner.lock().ok()?.pool_mut(Pool::Media).get(&key, t)
    }

    /// Fetch, decode, and center-crop an album tile on a background thread to exact `(target_w, target_h)`.
    pub fn request_cropped_image(
        &self,
        engine: Arc<zalo_engine::ZaloEngine>,
        src: String,
        target_w: u32,
        target_h: u32,
        rotate_deg: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<RenderImage>> {
        let trimmed = src.trim();
        if trimmed.is_empty() {
            return None;
        }
        let phys_w = target_w.clamp(64, 1024);
        let phys_h = target_h.clamp(64, 1024);
        let key = make_crop_key(trimmed, phys_w, phys_h, rotate_deg);
        let t = self.next_tick();
        let req_gen = {
            let mut g = self.inner.lock().ok()?;
            if let Some(hit) = g.pool_mut(Pool::Media).get(&key, t) {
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
        let sem = self.lanes.semaphore(FetchLane::ChatMedia);
        let key_bg = key;
        let fetch_w = phys_w.max(phys_h).clamp(240, 960);
        let is_local = trimmed.starts_with("file://");
        crate::runtime::spawn_bg(async move {
            let Ok(_permit) = sem.acquire().await else {
                return;
            };
            let bytes_res = if is_local {
                fetch_local_file_bytes(&engine, &src).await
            } else {
                fetch_raw_bytes(&engine, &src, fetch_w).await
            };
            let (decoded, failure_kind) = match bytes_res {
                Ok(b) => {
                    let img = tokio::task::spawn_blocking(move || {
                        decode_cropped_bytes_to_render_image(&b, phys_w, phys_h, rotate_deg)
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
                pool: Pool::Media,
                req_gen,
                key_bg,
                decoded,
                failure_kind,
            });
        });
        None
    }

    pub fn get_cached_mp4_poster(
        &self,
        local_path: &str,
        target_w: u32,
    ) -> Option<Arc<RenderImage>> {
        let trimmed = local_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let key = make_mp4_poster_key(trimmed, target_w);
        let t = self.next_tick();
        self.inner.lock().ok()?.pool_mut(Pool::Media).get(&key, t)
    }

    /// Extract and cache a 16:9 poster frame from a local `.mp4` attachment via `zalo-engine`.
    pub fn request_mp4_poster(
        &self,
        engine: Arc<zalo_engine::ZaloEngine>,
        local_path: String,
        target_w: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<RenderImage>> {
        let trimmed = local_path.trim();
        if trimmed.is_empty() {
            return None;
        }
        let w = target_w.clamp(120, 1280);
        let key = make_mp4_poster_key(trimmed, w);
        let t = self.next_tick();
        let req_gen = {
            let mut g = self.inner.lock().ok()?;
            if let Some(hit) = g.pool_mut(Pool::Media).get(&key, t) {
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
        let sem = self.lanes.semaphore(FetchLane::ChatMedia);
        let key_bg = key;
        let path_buf = PathBuf::from(trimmed);
        crate::runtime::spawn_bg(async move {
            let Ok(_permit) = sem.acquire().await else {
                return;
            };
            let (decoded, failure_kind) =
                match engine.media().extract_video_poster_png(&path_buf, w).await {
                    Ok(png_bytes) => {
                        let img = tokio::task::spawn_blocking(move || {
                            decode_bytes_to_render_image_sized(&png_bytes, w, 0)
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
                pool: Pool::Media,
                req_gen,
                key_bg,
                decoded,
                failure_kind,
            });
        });
        None
    }

    pub(crate) fn finish_pool_decode(args: FinishPoolDecode<'_>) {
        let FinishPoolDecode {
            inner,
            pending_drops,
            tick,
            pool,
            req_gen,
            key_bg,
            decoded,
            failure_kind,
        } = args;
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
                    g.pool_mut(pool)
                        .insert(key_bg.clone(), img, next_t, &mut dropped);
                } else {
                    let retries = g
                        .failed
                        .get(&key_bg)
                        .map(|(_, n)| *n)
                        .unwrap_or(0)
                        .saturating_add(1);
                    let kind = failure_kind.unwrap_or(MediaFailureKind::Transient);
                    g.record_failure_kind(key_bg.clone(), retries, kind);
                }
                ws_opt.unwrap_or_default()
            }
        } else {
            if let Some(img) = decoded {
                dropped.push(img);
            }
            Vec::new()
        };
        Self::enqueue_drops_into(pending_drops, dropped);
        for cb in waiters {
            cb(key_bg.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_fetch_lanes_have_isolated_permit_budgets() {
        let lanes = FetchLanes::new();
        assert_eq!(lanes.avatar_sem.available_permits(), AVATAR_FETCH_PERMITS);
        assert_eq!(
            lanes.chat_media_sem.available_permits(),
            CHAT_MEDIA_FETCH_PERMITS
        );
        assert_eq!(
            lanes.lightbox_hd_sem.available_permits(),
            LIGHTBOX_HD_FETCH_PERMITS
        );
        assert_eq!(lane_for_width(0), FetchLane::LightboxHd);
        assert_eq!(lane_for_width(64), FetchLane::Avatar);
        assert_eq!(lane_for_width(160), FetchLane::Avatar);
        assert_eq!(lane_for_width(240), FetchLane::ChatMedia);
        assert_eq!(lane_for_width(512), FetchLane::ChatMedia);
        assert_eq!(lane_for_width(960), FetchLane::ChatMedia);

        // Exhausting all avatar permits leaves chat_media and lightbox_hd completely untouched.
        let mut held = Vec::new();
        for _ in 0..AVATAR_FETCH_PERMITS {
            held.push(lanes.avatar_sem.try_acquire().unwrap());
        }
        assert!(lanes.avatar_sem.try_acquire().is_err());
        assert_eq!(
            lanes.chat_media_sem.available_permits(),
            CHAT_MEDIA_FETCH_PERMITS
        );
        assert_eq!(
            lanes.lightbox_hd_sem.available_permits(),
            LIGHTBOX_HD_FETCH_PERMITS
        );
        drop(held);
    }

    #[test]
    fn failure_kind_and_retry_failed_src_distinguish_expired_and_transient() {
        let cache = MediaCache::new();
        let url = "https://cdn.zdn.vn/pic.jpg?ts=123";
        let key_512 = make_key(url, 512, 0);
        let key_0 = make_key(url, 0, 0);
        {
            let mut g = cache.inner.lock().unwrap();
            g.record_failure_kind(key_512, 1, MediaFailureKind::Transient);
            g.record_failure_kind(key_0, 1, MediaFailureKind::Expired);
        }
        assert_eq!(
            cache.failure_kind_of(url, 512, 0),
            Some(MediaFailureKind::Transient)
        );
        assert_eq!(
            cache.failure_kind_of(url, 0, 0),
            Some(MediaFailureKind::Expired)
        );
        assert_eq!(cache.failure_kind_of(url, 960, 0), None);

        cache.retry_failed_src("https://cdn.zdn.vn/pic.jpg?ts=999");
        assert_eq!(cache.failure_kind_of(url, 512, 0), None);
        assert_eq!(cache.failure_kind_of(url, 0, 0), None);
    }
}
