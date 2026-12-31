//! GPUI `Global`-backed async media, emoji sprite, sticker animation, and rich-text bridge.
//!
//! Zero `static` or `OnceLock` mutable state: all coalescing, sticker playback, and hover
//! state lives inside per-`App` GPUI [`Global`] structs and resets cleanly on logout.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp, Global, RenderImage};
use zalo_domain::model::media::MediaFailureKind;
use zalo_domain::model::sticker::StickerFetchHint;
use zaly_state::media_cache::{MediaCache, StickerFrames};
use zaly_state::{AppEvent, AppRegistry};

mod render;

pub use render::{
    AsyncImgProps, PickerStickerProps, render_async_cover_img, render_async_img,
    render_inline_preview_text, render_local_async_img, render_picker_sticker_img,
    render_picker_sticker_img_with_hint, render_rich_text, render_sticker_img,
    render_sticker_img_interactive, render_sticker_url_interactive,
};

// ---------------------------------------------------------------------------
// Pure-std oneshot wakeup signal (zero tokio dependency in `zaly-ui`)
// ---------------------------------------------------------------------------

struct SignalInner<T> {
    value: Option<T>,
    closed: bool,
    waker: Option<Waker>,
}

/// Sender half of a single-use async wakeup signal; dropping without sending notifies the receiver.
pub struct OneShotSender<T> {
    inner: Arc<Mutex<SignalInner<T>>>,
    sent: bool,
}

/// Receiver half of a single-use async wakeup signal resolving to `Some(T)` or `None` when closed.
pub struct OneShotReceiver<T> {
    inner: Arc<Mutex<SignalInner<T>>>,
}

/// Create a paired [`OneShotSender`] / [`OneShotReceiver`].
pub fn oneshot_signal<T>() -> (OneShotSender<T>, OneShotReceiver<T>) {
    let inner = Arc::new(Mutex::new(SignalInner {
        value: None,
        closed: false,
        waker: None,
    }));
    (
        OneShotSender {
            inner: Arc::clone(&inner),
            sent: false,
        },
        OneShotReceiver { inner },
    )
}

impl<T> OneShotSender<T> {
    pub fn send(mut self, val: T) {
        self.sent = true;
        let waker = if let Ok(mut g) = self.inner.lock() {
            g.value = Some(val);
            g.closed = true;
            g.waker.take()
        } else {
            None
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl<T> Drop for OneShotSender<T> {
    fn drop(&mut self) {
        if self.sent {
            return;
        }
        let waker = if let Ok(mut g) = self.inner.lock() {
            g.closed = true;
            g.waker.take()
        } else {
            None
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl<T> OneShotReceiver<T> {
    /// Returns `true` when the sender was dropped without delivering a value.
    pub fn is_closed_empty(&self) -> bool {
        self.inner
            .lock()
            .map(|g| g.closed && g.value.is_none())
            .unwrap_or(true)
    }
}

impl<T> Future for OneShotReceiver<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Ok(mut g) = self.inner.lock() else {
            return Poll::Ready(None);
        };
        if let Some(val) = g.value.take() {
            Poll::Ready(Some(val))
        } else if g.closed {
            Poll::Ready(None)
        } else {
            g.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

// ---------------------------------------------------------------------------
// Per-App GPUI Globals (zero Rust `static` mutables)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct MediaNotifyGlobal {
    scheduled: bool,
    dirty: bool,
}

impl Global for MediaNotifyGlobal {}

const VISIBLE_STICKER_STALE_MS: u128 = 550;

#[derive(Clone, Debug)]
pub(super) struct StickerPlaySession {
    started_at: Instant,
    last_rendered_at: Instant,
    frame_count: usize,
    delay_ms: u32,
    /// `0` = continuous playback while visible (pruned once unrendered for `VISIBLE_STICKER_STALE_MS`);
    /// `> 0` = finite loop count (e.g. picker hover).
    loops: u32,
}

#[derive(Default)]
pub(super) struct StickerAnimatorGlobal {
    pub(super) session_gen: u64,
    pub(super) plays: HashMap<String, StickerPlaySession>,
    pub ticker_active: bool,
    pub picker_hovered: Option<String>,
}

fn sync_sticker_animator_session(
    g: &mut StickerAnimatorGlobal,
    session_gen: u64,
    logged_in: bool,
) -> bool {
    if !logged_in || g.session_gen != session_gen {
        g.session_gen = session_gen;
        g.plays.clear();
        g.picker_hovered = None;
        return logged_in;
    }
    true
}

impl Global for StickerAnimatorGlobal {}

#[derive(Default)]
pub struct UiHoverGlobal {
    pub hovered_mention: Option<(String, usize)>,
    pub hovered_link: Option<(String, usize)>,
}

impl Global for UiHoverGlobal {}

pub fn is_hovered_link(cx: &App, key: &str) -> bool {
    cx.try_global::<UiHoverGlobal>()
        .and_then(|g| g.hovered_link.as_ref())
        .is_some_and(|(k, _)| k == key)
}

pub fn set_hovered_link(cx: &mut App, key: &str, part_idx: usize, hovered: bool) -> bool {
    let g = cx.default_global::<UiHoverGlobal>();
    if hovered {
        let next = (key.to_string(), part_idx);
        if g.hovered_link.as_ref() != Some(&next) {
            g.hovered_link = Some(next);
            return true;
        }
    } else if g
        .hovered_link
        .as_ref()
        .is_some_and(|(k, idx)| k == key && *idx == part_idx)
    {
        g.hovered_link = None;
        return true;
    }
    false
}

/// Reset all transient UI globals (called on logout / session reset).
pub fn reset_ui_globals(cx: &mut App) {
    if cx.has_global::<StickerAnimatorGlobal>() {
        let g = cx.global_mut::<StickerAnimatorGlobal>();
        g.session_gen = g.session_gen.wrapping_add(1);
        g.plays.clear();
        g.ticker_active = false;
        g.picker_hovered = None;
    }
    if cx.has_global::<UiHoverGlobal>() {
        let g = cx.global_mut::<UiHoverGlobal>();
        g.hovered_mention = None;
        g.hovered_link = None;
    }
}

fn schedule_media_notify(key: String, cx: &mut App) {
    let already_scheduled = {
        let g = cx.default_global::<MediaNotifyGlobal>();
        g.dirty = true;
        if g.scheduled {
            true
        } else {
            g.scheduled = true;
            false
        }
    };
    if already_scheduled {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.update(|cx| {
                cx.default_global::<MediaNotifyGlobal>().dirty = false;
            });
            cx.background_executor()
                .timer(Duration::from_millis(24))
                .await;
            let key_clone = key.clone();
            let keep_going = cx.update(|cx| {
                if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                    reg.overlay.update(cx, |o, cx| {
                        o.media_cache_rev = o.media_cache_rev.wrapping_add(1);
                        cx.emit(AppEvent::MediaCacheUpdated(key_clone));
                        cx.notify();
                    });
                }
                let g = cx.default_global::<MediaNotifyGlobal>();
                if g.dirty {
                    true
                } else {
                    g.scheduled = false;
                    false
                }
            });
            if !keep_going {
                break;
            }
        }
    })
    .detach();
}

fn spawn_media_notify_task(rx: OneShotReceiver<String>, cx: &mut App) {
    if rx.is_closed_empty() {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        if let Some(key) = rx.await {
            cx.update(|cx| schedule_media_notify(key, cx));
        }
    })
    .detach();
}

// ---------------------------------------------------------------------------
// Async image / emoji / sticker request bridges
// ---------------------------------------------------------------------------

pub fn request_image(
    src: &str,
    width_hint: u32,
    rot: u32,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let src = src.trim();
    if src.is_empty() {
        return None;
    }
    let cache = cx.try_global::<MediaCache>()?.clone();
    if let Some(hit) = cache.get_cached(src, width_hint, rot) {
        return Some(hit);
    }
    let reg = AppRegistry::try_get(cx)?;
    let (sig_tx, sig_rx) = oneshot_signal();
    if let Some(hit) =
        reg.request_cached_image(&cache, src.to_string(), width_hint, rot, move |key| {
            sig_tx.send(key);
        })
    {
        return Some(hit);
    }
    spawn_media_notify_task(sig_rx, cx);
    None
}

pub fn request_local_image(
    src: &str,
    width_hint: u32,
    rot: u32,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let src = src.trim();
    if src.is_empty() {
        return None;
    }
    let cache = cx.try_global::<MediaCache>()?.clone();
    if let Some(hit) = cache.get_cached(src, width_hint, rot) {
        return Some(hit);
    }
    let reg = AppRegistry::try_get(cx)?;
    let (sig_tx, sig_rx) = oneshot_signal();
    if let Some(hit) =
        reg.request_local_cached_image(&cache, src.to_string(), width_hint, rot, move |key| {
            sig_tx.send(key);
        })
    {
        return Some(hit);
    }
    spawn_media_notify_task(sig_rx, cx);
    None
}

pub fn request_cropped_image(
    src: &str,
    phys_w: u32,
    phys_h: u32,
    rot: u32,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let src = src.trim();
    if src.is_empty() {
        return None;
    }
    let cache = cx.try_global::<MediaCache>()?.clone();
    if let Some(hit) = cache.get_cached_cropped(src, phys_w, phys_h, rot) {
        return Some(hit);
    }
    let reg = AppRegistry::try_get(cx)?;
    let (sig_tx, sig_rx) = oneshot_signal();
    if let Some(hit) =
        reg.request_cropped_image(&cache, src.to_string(), phys_w, phys_h, rot, move |key| {
            sig_tx.send(key);
        })
    {
        return Some(hit);
    }
    spawn_media_notify_task(sig_rx, cx);
    None
}

pub fn request_mp4_poster(
    local_path: &str,
    target_w: u32,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let local_path = local_path.trim();
    if local_path.is_empty() {
        return None;
    }
    let cache = cx.try_global::<MediaCache>()?.clone();
    if let Some(hit) = cache.get_cached_mp4_poster(local_path, target_w) {
        return Some(hit);
    }
    let reg = AppRegistry::try_get(cx)?;
    let (sig_tx, sig_rx) = oneshot_signal();
    if let Some(hit) =
        reg.request_mp4_poster(&cache, local_path.to_string(), target_w, move |key| {
            sig_tx.send(key);
        })
    {
        return Some(hit);
    }
    spawn_media_notify_task(sig_rx, cx);
    None
}

pub fn failure_kind_of(src: &str, width: u32, rot: u32, cx: &App) -> Option<MediaFailureKind> {
    cx.try_global::<MediaCache>()
        .and_then(|c| c.failure_kind_of(src, width, rot))
}

pub fn failure_kind_of_cropped(
    src: &str,
    phys_w: u32,
    phys_h: u32,
    rot: u32,
    cx: &App,
) -> Option<MediaFailureKind> {
    cx.try_global::<MediaCache>()
        .and_then(|c| c.failure_kind_of_cropped(src, phys_w, phys_h, rot))
}

pub fn retry_failed_src(src: &str, cx: &mut App) {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return;
    }
    MediaCache::retry_failed_src_on_app(cx, trimmed);
    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
        reg.overlay.update(cx, |o, cx| {
            o.media_cache_rev = o.media_cache_rev.wrapping_add(1);
            cx.notify();
        });
        reg.chat.update(cx, |_, cx| cx.notify());
    }
}

pub fn request_emoji(pos: &str, cx: &mut App) -> Option<Arc<RenderImage>> {
    let pos = pos.trim();
    if pos.is_empty() {
        return None;
    }
    let cache = cx.try_global::<MediaCache>()?.clone();
    if let Some(hit) = cache.get_cached_emoji_cell(pos) {
        return Some(hit);
    }
    let reg = AppRegistry::try_get(cx)?;
    let (sig_tx, sig_rx) = oneshot_signal();
    if let Some(hit) = reg.request_cached_emoji_cell(&cache, pos.to_string(), move |key| {
        sig_tx.send(key);
    }) {
        return Some(hit);
    }
    spawn_media_notify_task(sig_rx, cx);
    None
}

pub fn request_sticker_frames(
    sticker_id: i64,
    size: u32,
    cx: &mut App,
) -> Option<Arc<StickerFrames>> {
    request_sticker_frames_with_hint(sticker_id, size, StickerFetchHint::default(), cx)
}

pub fn request_sticker_frames_with_hint(
    sticker_id: i64,
    size: u32,
    hint: StickerFetchHint,
    cx: &mut App,
) -> Option<Arc<StickerFrames>> {
    if sticker_id <= 0 {
        return None;
    }
    let cache = cx.try_global::<MediaCache>()?.clone();
    if let Some(hit) = cache.get_cached_sticker_frames(sticker_id, size)
        && hit.retry_upgrade_at.is_none_or(|at| Instant::now() < at)
    {
        return Some(hit);
    }
    let reg = AppRegistry::try_get(cx)?;
    let (sig_tx, sig_rx) = oneshot_signal();
    let hit =
        reg.request_cached_sticker_frames_with_hint(&cache, sticker_id, size, hint, move |key| {
            sig_tx.send(key);
        });
    if !sig_rx.is_closed_empty() {
        spawn_media_notify_task(sig_rx, cx);
    }
    hit
}

pub fn request_sticker_frames_by_url(
    url: &str,
    size: u32,
    cx: &mut App,
) -> Option<Arc<StickerFrames>> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cache = cx.try_global::<MediaCache>()?.clone();
    if let Some(hit) = cache.get_cached_sticker_frames_by_url(trimmed, size) {
        return Some(hit);
    }
    let reg = AppRegistry::try_get(cx)?;
    let (sig_tx, sig_rx) = oneshot_signal();
    if let Some(hit) =
        reg.request_cached_sticker_frames_by_url(&cache, trimmed.to_string(), size, move |key| {
            sig_tx.send(key);
        })
    {
        return Some(hit);
    }
    spawn_media_notify_task(sig_rx, cx);
    None
}

pub fn request_gif_hover_frames(
    src: &str,
    target_w: u32,
    cx: &mut App,
) -> Option<Arc<StickerFrames>> {
    let src = src.trim();
    if src.is_empty() {
        return None;
    }
    let cache = cx.try_global::<MediaCache>()?.clone();
    let reg = AppRegistry::try_get(cx)?;
    let (sig_tx, sig_rx) = oneshot_signal();
    if let Some(hit) =
        reg.request_cached_gif_hover_frames(&cache, src.to_string(), target_w, move |key| {
            sig_tx.send(key);
        })
    {
        return Some(hit);
    }
    spawn_media_notify_task(sig_rx, cx);
    None
}

pub fn clear_gif_hover_frames(cx: &App) {
    if let Some(cache) = cx.try_global::<MediaCache>() {
        cache.clear_gif_hover_frames();
    }
}

pub fn zaly_brand_mark(is_dark: bool, cx: &App) -> Option<Arc<RenderImage>> {
    cx.try_global::<MediaCache>()
        .and_then(|c| c.zaly_brand_mark(is_dark))
}

// ---------------------------------------------------------------------------
// Sticker playback ticker (GPUI Global)
// ---------------------------------------------------------------------------

fn ensure_sticker_ticker(cx: &mut App) {
    let g = cx.default_global::<StickerAnimatorGlobal>();
    if g.ticker_active {
        return;
    }
    g.ticker_active = true;
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            let (any_active, next_ms) = cx.update(|cx| {
                let (window_focused, reduce_motion, session_gen, logged_in) =
                    AppRegistry::try_get(cx)
                        .map(|reg| {
                            let sess = reg.session.read(cx);
                            (
                                reg.is_window_focused(),
                                reg.settings.read(cx).shell_settings.reduce_motion
                                    || cx.reduce_motion(),
                                sess.session_gen,
                                sess.logged_in,
                            )
                        })
                        .unwrap_or((true, cx.reduce_motion(), 0, false));
                let g = cx.default_global::<StickerAnimatorGlobal>();
                if !sync_sticker_animator_session(g, session_gen, logged_in)
                    || !window_focused
                    || reduce_motion
                {
                    g.plays.clear();
                    g.ticker_active = false;
                    return (false, 90u32);
                }
                let now = Instant::now();
                let mut min_delay = 140u32;
                g.plays.retain(|_, sess| {
                    let alive = if sess.loops == 0 {
                        now.duration_since(sess.last_rendered_at).as_millis()
                            < VISIBLE_STICKER_STALE_MS
                    } else {
                        let total_ms = (sess.frame_count as u64)
                            * (sess.delay_ms as u64)
                            * (sess.loops as u64);
                        now.duration_since(sess.started_at).as_millis() < total_ms as u128
                    };
                    if alive {
                        min_delay = min_delay.min(sess.delay_ms.clamp(35, 160));
                    }
                    alive
                });
                if g.plays.is_empty() {
                    g.ticker_active = false;
                }
                (!g.plays.is_empty(), min_delay)
            });

            if !any_active {
                cx.update(|cx| {
                    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                        reg.overlay.update(cx, |o, cx| {
                            o.media_cache_rev = o.media_cache_rev.wrapping_add(1);
                            cx.notify();
                        });
                    }
                });
                break;
            }

            cx.background_executor()
                .timer(Duration::from_millis(next_ms as u64))
                .await;

            cx.update(|cx| {
                if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                    reg.overlay.update(cx, |o, cx| {
                        o.media_cache_rev = o.media_cache_rev.wrapping_add(1);
                        cx.notify();
                    });
                }
            });
        }
    })
    .detach();
}

/// Keep a visible animated chat sticker playing continuously while the window is active
/// and `reduce_motion` is off; automatically stops once scrolled out of view.
pub(super) fn touch_visible_sticker(
    instance_key: &str,
    frame_count: usize,
    delay_ms: u32,
    reduce_motion: bool,
    cx: &mut App,
) {
    if frame_count <= 1 || reduce_motion {
        return;
    }
    let (window_focused, session_gen, logged_in) = AppRegistry::try_get(cx)
        .map(|reg| {
            let sess = reg.session.read(cx);
            (reg.is_window_focused(), sess.session_gen, sess.logged_in)
        })
        .unwrap_or((true, 0, false));
    if !window_focused || !logged_in {
        return;
    }
    let now = Instant::now();
    let clamped_delay = delay_ms.clamp(35, 450);
    {
        let g = cx.default_global::<StickerAnimatorGlobal>();
        if !sync_sticker_animator_session(g, session_gen, logged_in) {
            return;
        }
        if let Some(sess) = g.plays.get_mut(instance_key) {
            sess.last_rendered_at = now;
            sess.frame_count = frame_count;
            sess.delay_ms = clamped_delay;
        } else {
            if g.plays.len() > 64 {
                g.plays.retain(|_, s| {
                    now.duration_since(s.last_rendered_at).as_millis() < VISIBLE_STICKER_STALE_MS
                });
                if g.plays.len() > 64 {
                    g.plays.clear();
                }
            }
            g.plays.insert(
                instance_key.to_string(),
                StickerPlaySession {
                    started_at: now,
                    last_rendered_at: now,
                    frame_count,
                    delay_ms: clamped_delay,
                    loops: 0,
                },
            );
        }
    }
    ensure_sticker_ticker(cx);
}

pub(super) fn start_sticker_loops(
    instance_key: String,
    frame_count: usize,
    delay_ms: u32,
    loops: u32,
    cx: &mut App,
) {
    if frame_count <= 1 || loops == 0 {
        return;
    }
    let (session_gen, logged_in) = AppRegistry::try_get(cx)
        .map(|reg| {
            let sess = reg.session.read(cx);
            (sess.session_gen, sess.logged_in)
        })
        .unwrap_or((0, false));
    if !logged_in {
        return;
    }
    let now = Instant::now();
    {
        let g = cx.default_global::<StickerAnimatorGlobal>();
        if !sync_sticker_animator_session(g, session_gen, logged_in) {
            return;
        }
        if g.plays.len() > 64 {
            g.plays.clear();
        }
        g.plays.insert(
            instance_key,
            StickerPlaySession {
                started_at: now,
                last_rendered_at: now,
                frame_count,
                delay_ms: delay_ms.clamp(35, 450),
                loops,
            },
        );
    }
    ensure_sticker_ticker(cx);
}

pub(super) fn stop_sticker_loop(instance_key: &str, cx: &mut App) {
    if cx.has_global::<StickerAnimatorGlobal>() {
        cx.global_mut::<StickerAnimatorGlobal>()
            .plays
            .remove(instance_key);
    }
}

pub(super) fn is_sticker_playing(instance_key: &str, cx: &App) -> bool {
    let Some(g) = cx.try_global::<StickerAnimatorGlobal>() else {
        return false;
    };
    let Some(sess) = g.plays.get(instance_key) else {
        return false;
    };
    if sess.loops == 0 {
        return Instant::now()
            .duration_since(sess.last_rendered_at)
            .as_millis()
            < VISIBLE_STICKER_STALE_MS;
    }
    let elapsed_ms = Instant::now().duration_since(sess.started_at).as_millis() as u64;
    let total_ms = (sess.frame_count as u64) * (sess.delay_ms as u64) * (sess.loops as u64);
    elapsed_ms < total_ms
}

pub(super) fn current_sticker_frame_idx(instance_key: &str, frame_count: usize, cx: &App) -> usize {
    if frame_count <= 1 {
        return 0;
    }
    let Some(g) = cx.try_global::<StickerAnimatorGlobal>() else {
        return 0;
    };
    let Some(sess) = g.plays.get(instance_key) else {
        return 0;
    };
    if sess.delay_ms == 0 {
        return 0;
    }
    let elapsed_ms = Instant::now().duration_since(sess.started_at).as_millis() as u64;
    if sess.loops > 0 {
        let total_ms = (sess.frame_count as u64) * (sess.delay_ms as u64) * (sess.loops as u64);
        if elapsed_ms >= total_ms {
            return 0;
        }
    }
    ((elapsed_ms / sess.delay_ms as u64) as usize) % frame_count
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll, Wake, Waker};

    use super::*;

    struct CountWake(AtomicUsize);
    impl Wake for CountWake {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn oneshot_signal_resolves_to_none_and_wakes_on_sender_drop() {
        let (tx, mut rx) = oneshot_signal::<String>();
        assert!(!rx.is_closed_empty());

        let wakes = Arc::new(CountWake(AtomicUsize::new(0)));
        let waker = Waker::from(Arc::clone(&wakes));
        let mut cx = Context::from_waker(&waker);
        assert_eq!(Pin::new(&mut rx).poll(&mut cx), Poll::Pending);

        drop(tx);
        assert!(rx.is_closed_empty());
        assert_eq!(wakes.0.load(Ordering::Relaxed), 1);
        assert_eq!(Pin::new(&mut rx).poll(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn oneshot_signal_delivers_value_without_closed_empty_flag() {
        let (tx, mut rx) = oneshot_signal::<String>();
        tx.send("ok".to_string());
        assert!(!rx.is_closed_empty());

        let waker = Waker::from(Arc::new(CountWake(AtomicUsize::new(0))));
        let mut cx = Context::from_waker(&waker);
        assert_eq!(
            Pin::new(&mut rx).poll(&mut cx),
            Poll::Ready(Some("ok".to_string()))
        );
    }

    #[test]
    fn sticker_animator_clears_plays_and_hover_on_logout_or_session_switch() {
        let now = Instant::now();
        let mut g = StickerAnimatorGlobal {
            session_gen: 1,
            plays: HashMap::from([(
                "chat:t1:m1:50400".to_string(),
                StickerPlaySession {
                    started_at: now,
                    last_rendered_at: now,
                    frame_count: 12,
                    delay_ms: 80,
                    loops: 0,
                },
            )]),
            ticker_active: true,
            picker_hovered: Some("picker:50400".to_string()),
        };

        assert!(sync_sticker_animator_session(&mut g, 1, true));
        assert_eq!(g.plays.len(), 1);

        // Session switch clears prior account keys.
        assert!(sync_sticker_animator_session(&mut g, 2, true));
        assert!(g.plays.is_empty());
        assert!(g.picker_hovered.is_none());

        // Logout clears state and signals ticker stop.
        g.plays.insert(
            "chat:t2:m2:50401".to_string(),
            StickerPlaySession {
                started_at: now,
                last_rendered_at: now,
                frame_count: 10,
                delay_ms: 80,
                loops: 0,
            },
        );
        assert!(!sync_sticker_animator_session(&mut g, 2, false));
        assert!(g.plays.is_empty());
        assert!(g.picker_hovered.is_none());
    }
}
