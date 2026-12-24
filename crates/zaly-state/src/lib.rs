#![deny(unsafe_code)]
//! Scoped GPUI reactive stores, GPU media cache, runtime bridge, event pump, and unified actions for Zaly.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, AsyncApp, Entity, Global, RenderImage};
use time::UtcOffset;
use zalo_domain::i18n::Lang;
use zalo_domain::model as domain;
use zalo_domain::model::call::LiveFrame;
use zalo_domain::ports::platform::{PlatformShell, SoundItem, SoundPort, UpdaterPort};
use zalo_engine::ZaloEngine;
use zaly_platform::PlatformServices;

pub mod actions;
pub mod event_pump;
mod event_pump_calls;
pub mod media_cache;
pub mod media_decode;
mod media_decode_sticker;
mod media_pools;
pub mod runtime;
pub mod runtime_fonts;
mod runtime_shell;
pub mod stores;
pub mod video_player;
mod video_player_ffmpeg;

pub use stores::{
    ActiveCallSnapshot, ActiveMenu, ActiveModal, AppEvent, CachedDocumentPreview, CachedPdfPage,
    CallDevicesSnapshot, CallStore, CallWindowRegistry, ChatScrollRequest, ChatStore, ComposerFmt,
    ComposerStore, ContactsTab, ConversationStore, DOC_ZOOM_MAX, DOC_ZOOM_MIN, DisplayInfo,
    DocumentPreviewCache, DocumentPreviewPhase, DocumentPreviewSession, FmtOp,
    GroupInvitePreviewState, GroupMemberUi, GroupUi, IncomingPopupState, InfoStore, LightboxItem,
    LightboxState, MAX_DOC_CACHE_BYTES, MAX_DOC_CACHE_ENTRIES, MainTab, MediaRotation,
    MsgDetailState, MsgPreviewModalState, OverlayStore, ParsedRichPaste, PendingAttachment,
    PickerStore, PickerTarget, ReactionBurst, ReminderDetailState, RichSpan, RichTextStyle,
    SelectedMsgKey, SessionStore, SettingsStore, SettingsTab, SideCtxMenu, SideCtxTarget,
    SidebarFilter, SocialStore, SyncProgress, ToastState, clamp_doc_zoom,
};

/// Lock-free monotonic clock recording the latest user UI interaction inside an [`AppRegistry`].
#[derive(Clone, Debug)]
pub struct ActivityClock {
    epoch: Instant,
    last_ms: Arc<AtomicU64>,
}

impl Default for ActivityClock {
    fn default() -> Self {
        Self::new()
    }
}

impl ActivityClock {
    pub fn new() -> Self {
        Self::with_epoch(Instant::now())
    }

    pub fn with_epoch(epoch: Instant) -> Self {
        Self {
            epoch,
            last_ms: Arc::new(AtomicU64::new(0)),
        }
    }

    /// Record user activity at `Instant::now()`.
    #[inline]
    pub fn touch(&self) {
        self.touch_at(Instant::now());
    }

    /// Record user activity at a specific monotonic instant.
    #[inline]
    pub fn touch_at(&self, now: Instant) {
        let ms = now
            .saturating_duration_since(self.epoch)
            .as_millis()
            .min(u64::MAX as u128) as u64;
        self.last_ms.fetch_max(ms, Ordering::Relaxed);
    }

    /// Return elapsed idle duration since the most recent recorded user activity.
    #[inline]
    pub fn idle_elapsed(&self) -> Duration {
        self.idle_elapsed_at(Instant::now())
    }

    /// Return elapsed idle duration at a specific monotonic instant.
    #[inline]
    pub fn idle_elapsed_at(&self, now: Instant) -> Duration {
        let now_ms = now
            .saturating_duration_since(self.epoch)
            .as_millis()
            .min(u64::MAX as u128) as u64;
        let last = self.last_ms.load(Ordering::Relaxed);
        Duration::from_millis(now_ms.saturating_sub(last))
    }
}

#[derive(Clone, Debug)]
enum PlatformPersistCmd {
    ShellPatch(Box<domain::settings::ShellSettingsPatch>),
    WindowGeometry {
        width: f64,
        height: f64,
        maximized: bool,
    },
    WindowBounds {
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        scale: f64,
        maximized: bool,
    },
}

fn spawn_platform_persist_worker(
    platform: Arc<PlatformServices>,
) -> tokio::sync::mpsc::UnboundedSender<PlatformPersistCmd> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<PlatformPersistCmd>();
    runtime::tokio_rt().spawn(async move {
        while let Some(cmd) = rx.recv().await {
            let plat = Arc::clone(&platform);
            let _ = tokio::task::spawn_blocking(move || match cmd {
                PlatformPersistCmd::ShellPatch(patch) => {
                    let _ = plat.update_shell_settings(&patch);
                }
                PlatformPersistCmd::WindowGeometry {
                    width,
                    height,
                    maximized,
                } => {
                    plat.save_window_geometry(width, height, maximized);
                }
                PlatformPersistCmd::WindowBounds {
                    x,
                    y,
                    width,
                    height,
                    scale,
                    maximized,
                } => {
                    plat.save_window_bounds(x, y, width, height, scale, maximized);
                }
            })
            .await;
        }
    });
    tx
}

/// Single GPUI [`Global`] composition hub holding all 10 scoped entity stores and runtime services.
#[derive(Clone)]
pub struct AppRegistry {
    pub session: Entity<SessionStore>,
    pub conversation: Entity<ConversationStore>,
    pub chat: Entity<ChatStore>,
    pub composer: Entity<ComposerStore>,
    pub info: Entity<InfoStore>,
    pub social: Entity<SocialStore>,
    pub picker: Entity<PickerStore>,
    pub call: Entity<CallStore>,
    pub overlay: Entity<OverlayStore>,
    pub settings: Entity<SettingsStore>,
    pub(crate) engine: Arc<ZaloEngine>,
    pub(crate) platform: Arc<PlatformServices>,
    settings_write_tx: tokio::sync::mpsc::UnboundedSender<PlatformPersistCmd>,
    pub frames: Arc<zalo_rtc::FrameHub>,
    pub call_windows: Arc<Mutex<CallWindowRegistry>>,
    pub display_info: Arc<Mutex<DisplayInfo>>,
    pub clipboard: runtime::ClipboardSlot,
    pub activity: ActivityClock,
    pub local_utc_offset: UtcOffset,
}

impl Global for AppRegistry {}

impl AppRegistry {
    pub fn try_get(cx: &App) -> Option<&Self> {
        cx.try_global::<Self>()
    }

    pub fn get(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn cloned(cx: &App) -> Self {
        cx.global::<Self>().clone()
    }

    pub fn lang(&self, cx: &App) -> Lang {
        self.settings.read(cx).lang()
    }

    pub fn lang_async(&self, cx: &AsyncApp) -> Lang {
        cx.update(|cx| self.settings.read(cx).lang())
    }

    pub fn session_gen(&self, cx: &App) -> u64 {
        self.session.read(cx).session_gen
    }

    pub fn logged_in(&self, cx: &App) -> bool {
        self.session.read(cx).logged_in
    }

    pub fn session_guard(&self, cx: &App) -> runtime::SessionSnapshotGuard {
        runtime::SessionSnapshotGuard::from_store(self.session.read(cx))
    }

    /// Construct a [`video_player::VideoPlayer`] bound to the active account's managed video cache dirs.
    pub fn new_video_player(&self) -> video_player::VideoPlayer {
        let mut vp = video_player::VideoPlayer::new();
        self.sync_video_player_cache_dirs(&mut vp);
        vp
    }

    /// Update a [`video_player::VideoPlayer`] with the active account's `files_dir` and `thumbs_dir`.
    pub fn sync_video_player_cache_dirs(&self, player: &mut video_player::VideoPlayer) {
        player.set_managed_cache_dirs(
            self.engine.media().files_dir(),
            self.engine.media().thumbs_dir(),
        );
    }

    /// Read the latest decoded video frame for `slot` from the engine's instance-owned [`zalo_rtc::FrameHub`].
    pub fn live_frame(&self, slot: &str) -> Option<LiveFrame> {
        self.engine.calls().frame(slot)
    }

    pub fn set_display_info(&self, info: DisplayInfo, cx: &mut App) {
        if let Ok(mut guard) = self.display_info.lock() {
            *guard = info.clone();
        }
        self.settings.update(cx, |s, cx| {
            s.display_info = info;
            cx.notify();
        });
    }

    pub fn show_toast(&self, msg: impl Into<String>, error: bool, cx: &mut App) {
        let raw = msg.into();
        let text = actions::sanitize_toast_message(&raw, error, self.lang(cx));
        if text.is_empty() {
            return;
        }
        self.overlay.update(cx, |o, cx| {
            o.show_toast(text, error, cx);
        });
    }

    pub fn sync_unread_badge(&self, cx: &App) {
        let total = self.conversation.read(cx).unread_total();
        self.platform.set_unread_badge(total);
    }

    pub fn saved_chat_window_size(&self) -> (f64, f64, bool) {
        self.platform.saved_chat_window_size()
    }

    pub fn saved_chat_window_bounds(&self) -> (Option<(f64, f64)>, f64, f64, bool) {
        self.platform.saved_chat_window_bounds()
    }

    pub fn set_window_focused(&self, focused: bool) {
        self.platform.set_window_focused(focused);
    }

    pub fn is_window_focused(&self) -> bool {
        self.platform.window_focused()
    }

    /// Record an active user UI interaction (mouse, scroll, keyboard, IME, or window action).
    #[inline]
    pub fn touch_user_activity(&self) {
        self.activity.touch();
    }

    /// Elapsed monotonic time since the user last interacted with the UI.
    #[inline]
    pub fn user_idle_elapsed(&self) -> Duration {
        self.activity.idle_elapsed()
    }

    pub fn save_window_geometry(&self, width: f64, height: f64, maximized: bool) {
        if self.is_quitting() {
            self.platform.save_window_geometry(width, height, maximized);
        } else {
            let _ = self
                .settings_write_tx
                .send(PlatformPersistCmd::WindowGeometry {
                    width,
                    height,
                    maximized,
                });
        }
    }

    pub fn save_window_bounds(
        &self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        scale: f64,
        maximized: bool,
    ) {
        if self.is_quitting() {
            self.platform
                .save_window_bounds(x, y, width, height, scale, maximized);
        } else {
            let _ = self
                .settings_write_tx
                .send(PlatformPersistCmd::WindowBounds {
                    x,
                    y,
                    width,
                    height,
                    scale,
                    maximized,
                });
        }
    }

    pub fn mark_quitting(&self) {
        self.platform.mark_quitting();
    }

    pub fn is_quitting(&self) -> bool {
        self.platform.is_quitting()
    }

    pub fn tray_available(&self) -> bool {
        self.platform.tray_available()
    }

    pub fn effective_download_dir(&self) -> PathBuf {
        self.platform.effective_download_dir()
    }

    pub fn list_sounds(&self, prefix: &str, lang: Lang) -> Vec<SoundItem> {
        self.platform.sound_service().list_sounds(prefix, lang)
    }

    pub fn apply_loaded_shell_settings(
        &self,
        next: domain::settings::ShellSettings,
        cx: &mut App,
    ) -> domain::settings::ShellSettings {
        self.engine.set_lang(Lang::from_code(&next.lang));
        self.engine
            .set_anti_recall_policy(next.anti_recall_policy());
        let cache_dirs = (
            self.engine.media().files_dir(),
            self.engine.media().thumbs_dir(),
        );
        self.settings.update(cx, |s, cx| {
            s.apply_shell_settings(next.clone());
            s.font_apply_seq = s.font_apply_seq.wrapping_add(1);
            cx.notify();
        });
        self.overlay.update(cx, |o, cx| {
            o.sync_dock_from_settings(&next);
            o.video_cache_dirs = cache_dirs;
            cx.notify();
        });
        self.composer.update(cx, |c, cx| {
            c.composer_fmt_open = next.composer_fmt_open;
            if !c.has_persistable_draft() {
                c.composer_fmt
                    .apply_default_style_tokens(next.composer_default_style.as_deref());
            }
            cx.notify();
        });
        if let Some(ref fam) = next.ui_font_family {
            self.register_custom_font_async(fam.clone(), cx);
        }
        actions::call_devices::sync_call_settings_to_engine(cx);
        next
    }

    pub fn switch_account_shell_settings_async(&self, uid: Option<String>, cx: &mut App) {
        let expected_gen = self.session.read(cx).session_gen;
        let reg = self.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let plat = Arc::clone(&reg.platform);
            let Ok(next) = runtime::spawn_bg(async move {
                tokio::task::spawn_blocking(move || plat.set_active_account(uid.as_deref())).await
            })
            .await
            else {
                return;
            };
            if let Ok(settings) = next {
                cx.update(|cx| {
                    if reg.session.read(cx).session_gen == expected_gen {
                        let _ = reg.apply_loaded_shell_settings(settings, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub fn update_shell_settings(
        &self,
        patch: &domain::settings::ShellSettingsPatch,
        cx: &mut App,
    ) -> domain::settings::ShellSettings {
        if patch.auto_lock_minutes.is_some() {
            self.touch_user_activity();
        }
        let next = self.settings.update(cx, |s, cx| {
            let merged = s.shell_settings.apply_patch(patch);
            s.apply_shell_settings(merged.clone());
            if patch.call_noise_suppression.is_some() {
                s.audio_loopback_ns = merged.call_noise_suppression;
            }
            cx.notify();
            merged
        });
        self.engine.set_lang(Lang::from_code(&next.lang));
        self.engine
            .set_anti_recall_policy(next.anti_recall_policy());
        if patch.call_input_device.is_some()
            || patch.call_output_device.is_some()
            || patch.call_camera_device.is_some()
        {
            let engine = Arc::clone(&self.engine);
            let inp = next.call_input_device.clone();
            let out = next.call_output_device.clone();
            let cam = next.call_camera_device.clone();
            runtime::spawn_bg(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    engine.calls().sync_device_prefs(&inp, &out, &cam);
                })
                .await;
            });
        }
        if let Some(ns) = patch.call_noise_suppression {
            let engine = Arc::clone(&self.engine);
            runtime::spawn_bg(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    let _ = engine.calls().set_call_noise_suppression(ns);
                })
                .await;
            });
        }
        if patch.video_mirror.is_some()
            || patch.video_filter.is_some()
            || patch.virtual_bg_mode.is_some()
            || patch.virtual_bg_custom_path.is_some()
        {
            let vfx = next.video_effects_config();
            let engine = Arc::clone(&self.engine);
            runtime::spawn_bg(async move {
                engine.calls().update_camera_preview_effects(vfx.clone());
                let _ = engine.calls().set_call_video_effects(vfx).await;
            });
        }
        if patch.sidebar_collapsed.is_some()
            || patch.dock_reveal_mode.is_some()
            || patch.dock_pill_y_ratio.is_some()
        {
            self.overlay.update(cx, |o, cx| {
                o.sync_dock_from_settings(&next);
                cx.notify();
            });
        }
        if let Some(fmt_open) = patch.composer_fmt_open {
            self.composer.update(cx, |c, cx| {
                c.composer_fmt_open = fmt_open;
                cx.notify();
            });
        }
        let _ = self
            .settings_write_tx
            .send(PlatformPersistCmd::ShellPatch(Box::new(patch.clone())));
        next
    }

    /// Load custom `.ttf`/`.otf` font bytes off the UI thread and register them with GPUI's text system.
    pub fn register_custom_font_async(&self, family: String, cx: &mut App) {
        let seq = self.settings.update(cx, |s, _| {
            s.font_apply_seq = s.font_apply_seq.wrapping_add(1);
            s.font_apply_seq
        });
        let trimmed = family.trim().to_string();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Inter") || trimmed == ".SystemUIFont"
        {
            return;
        }
        let reg = self.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let res = runtime::spawn_bg(async move {
                tokio::task::spawn_blocking(move || runtime_fonts::load_font_family_bytes(&trimmed))
                    .await
                    .map_err(|e| e.to_string())?
            })
            .await;
            if let Ok(Ok(faces)) = res
                && !faces.is_empty()
            {
                cx.update(|cx| {
                    if reg.settings.read(cx).font_apply_seq != seq {
                        return;
                    }
                    if let Err(err) = cx.text_system().add_fonts(faces) {
                        tracing::warn!("[fonts] failed registering custom font faces: {err}");
                        return;
                    }
                    reg.settings.update(cx, |_, cx| cx.notify());
                });
            }
        })
        .detach();
    }

    pub fn shrink_db_memory(&self) {
        self.engine.shrink_db_memory();
    }

    pub fn logs_dir(&self) -> std::path::PathBuf {
        self.platform.data_dir().to_path_buf()
    }

    pub fn app_log_path(&self) -> std::path::PathBuf {
        zalo_domain::paths::app_log_path(self.platform.data_dir())
    }

    pub fn crash_log_path(&self) -> std::path::PathBuf {
        zalo_domain::paths::crash_log_path(self.platform.data_dir())
    }

    pub fn cached_user_mini(&self, uid: &str) -> Option<domain::UserMini> {
        self.engine.social().cached_user_mini(uid)
    }

    pub fn tokenize_emoji(&self, text: &str) -> Vec<domain::sticker::EmojiPart> {
        self.engine.stickers().tokenize_emoji(text)
    }

    pub fn emoji_only_count(&self, text: &str) -> Option<usize> {
        self.engine.stickers().emoji_only_count(text)
    }

    pub fn emoji_pos(&self, code: &str) -> Option<String> {
        self.engine.stickers().emoji_pos(code)
    }

    pub fn emoji_group_label(index: usize, lang: Lang) -> &'static str {
        zalo_engine::stickers::emoji::emoji_group_label_with_lang(index, lang)
    }

    pub fn resolve_picker_insert(&self, code: &str, pos: &str) -> String {
        actions::chat_draft::resolve_picker_insert(&self.engine, code, pos)
    }

    pub fn convert_instant_shortcode(&self, draft: &str) -> Option<String> {
        actions::chat_draft::convert_instant_shortcode(&self.engine, draft)
    }

    pub fn resolve_cloud_id(&self, cx: &App) -> Option<String> {
        self.conversation.read(cx).resolve_cloud_id(&self.engine)
    }

    pub fn downloaded_sticker_packs(&self, cx: &App) -> Vec<domain::StickerPack> {
        self.picker.read(cx).downloaded_packs(&self.engine)
    }

    pub fn polls_for_thread(&self, tid: &str) -> Vec<domain::PollHistoryEntry> {
        self.engine.productivity().polls_for_thread(tid)
    }

    pub fn mark_all_notifs_read(&self, cx: &mut App) {
        let sess_gen = self.session_gen(cx);
        let (seen_ts, read_ids) = self.social.update(cx, |s, cx| {
            let res = s.mark_all_notifs_read();
            cx.notify();
            res
        });
        let unread_tids = self.conversation.update(cx, |c, cx| {
            let cleared = c.clear_all_visible_unread();
            if !cleared.is_empty() {
                cx.notify();
            }
            cleared
        });
        self.sync_unread_badge(cx);

        let settings = self.settings.read(cx).shell_settings.clone();
        let hide_delivered = settings.hide_delivered;
        let hide_seen = settings.hide_seen;
        let engine = Arc::clone(&self.engine);
        runtime::spawn_bg(async move {
            let eng_blk = Arc::clone(&engine);
            let _ = tokio::task::spawn_blocking(move || {
                if eng_blk.current_session_gen() == sess_gen {
                    eng_blk.social().save_notif_read_state(seen_ts, &read_ids);
                }
            })
            .await;
            if !unread_tids.is_empty() && engine.current_session_gen() == sess_gen {
                let _ = engine
                    .messaging()
                    .mark_all_threads_read(&unread_tids, hide_delivered, hide_seen)
                    .await;
            }
        });
    }

    pub fn mark_notif_read(&self, notif_id: &str, thread_id: &str, cx: &mut App) {
        let sess_gen = self.session_gen(cx);
        let to_save = self.social.update(cx, |s, cx| {
            let mut snapshot = s.mark_notif_read(notif_id);
            if !thread_id.is_empty()
                && let Some(snap2) = s.mark_thread_notifs_read(thread_id)
            {
                snapshot = Some(snap2);
            }
            cx.notify();
            snapshot
        });
        if let Some((seen_ts, read_ids)) = to_save {
            let engine = Arc::clone(&self.engine);
            runtime::spawn_bg(async move {
                let _ = tokio::task::spawn_blocking(move || {
                    if engine.current_session_gen() == sess_gen {
                        engine.social().save_notif_read_state(seen_ts, &read_ids);
                    }
                })
                .await;
            });
        }
    }

    pub fn sync_native_window_theme(&self, dark: bool, caption_rgb: u32, text_rgb: u32) {
        self.platform
            .sync_native_window_theme(dark, caption_rgb, text_rgb);
    }

    pub fn request_cached_image(
        &self,
        cache: &media_cache::MediaCache,
        src: String,
        width: u32,
        rotate_deg: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<RenderImage>> {
        cache.request_image(Arc::clone(&self.engine), src, width, rotate_deg, on_ready)
    }

    pub fn request_local_cached_image(
        &self,
        cache: &media_cache::MediaCache,
        src: String,
        width: u32,
        rotate_deg: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<RenderImage>> {
        cache.request_local_image(Arc::clone(&self.engine), src, width, rotate_deg, on_ready)
    }

    pub fn request_cached_emoji_cell(
        &self,
        cache: &media_cache::MediaCache,
        pos: String,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<RenderImage>> {
        cache.request_emoji_cell(Arc::clone(&self.engine), pos, on_ready)
    }

    pub fn request_cached_sticker_frames(
        &self,
        cache: &media_cache::MediaCache,
        sticker_id: i64,
        size: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<media_cache::StickerFrames>> {
        cache.request_sticker_frames(
            Arc::clone(&self.engine),
            sticker_id,
            size,
            domain::StickerFetchHint::default(),
            on_ready,
        )
    }

    pub fn request_cached_sticker_frames_with_hint(
        &self,
        cache: &media_cache::MediaCache,
        sticker_id: i64,
        size: u32,
        hint: domain::StickerFetchHint,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<media_cache::StickerFrames>> {
        cache.request_sticker_frames(Arc::clone(&self.engine), sticker_id, size, hint, on_ready)
    }

    pub fn request_cached_sticker_frames_by_url(
        &self,
        cache: &media_cache::MediaCache,
        url: String,
        size: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<media_cache::StickerFrames>> {
        cache.request_sticker_frames_by_url(Arc::clone(&self.engine), url, size, on_ready)
    }

    pub fn request_cached_gif_hover_frames(
        &self,
        cache: &media_cache::MediaCache,
        src: String,
        target_w: u32,
        on_ready: impl FnOnce(String) + Send + 'static,
    ) -> Option<Arc<media_cache::StickerFrames>> {
        cache.request_gif_hover_frames(Arc::clone(&self.engine), src, target_w, on_ready)
    }

    /// Reset all scoped stores and GPU caches when logging out or switching accounts.
    pub fn reset_session_stores(&self, cx: &mut App) {
        actions::call_devices::stop_all_device_tests(cx);
        self.clipboard.clear();
        self.platform.sound_service().stop_ringtone_loop();
        self.platform.sound_service().stop_preview();
        self.platform.close_incoming_call_notification();
        let stale_voice_tmp = self.chat.update(cx, |c, _| c.voice_temp_path.take());
        let stale_paste_temps = self.composer.update(cx, |c, cx| {
            let temps = c.drain_tracked_paste_temps();
            c.reset();
            cx.notify();
            temps
        });
        let engine_bg = Arc::clone(&self.engine);
        runtime::spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                if let Some(p) = stale_voice_tmp {
                    engine_bg.media().cleanup_voice_temp(&p);
                }
                engine_bg.media().cleanup_stale_voice_temps();
                for p in stale_paste_temps {
                    if runtime::is_managed_paste_temp_file(&p) {
                        let _ = std::fs::remove_file(p);
                    }
                }
            })
            .await
            .ok();
        });

        let next_gen = self.engine.current_session_gen();
        self.session.update(cx, |s, cx| {
            s.reset(next_gen);
            cx.emit(AppEvent::LoggedInChanged(false));
            cx.notify();
        });
        self.switch_account_shell_settings_async(None, cx);
        self.conversation.update(cx, |c, cx| {
            c.reset();
            cx.notify();
        });
        self.chat.update(cx, |c, cx| {
            c.reset();
            cx.notify();
        });
        self.info.update(cx, |i, cx| {
            i.reset();
            cx.notify();
        });
        self.social.update(cx, |s, cx| {
            s.reset();
            cx.notify();
        });
        self.picker.update(cx, |p, cx| {
            p.reset();
            cx.notify();
        });
        self.call.update(cx, |c, cx| {
            c.reset();
            cx.emit(AppEvent::SyncIncomingCallWindow(None));
            cx.emit(AppEvent::SyncActiveCallWindow(ActiveCallSnapshot::None));
            cx.notify();
        });
        let doc_drops = self.overlay.update(cx, |o, cx| {
            let drops = o.reset();
            cx.emit(AppEvent::StateChanged);
            cx.notify();
            drops
        });

        if let Ok(mut reg) = self.call_windows.lock() {
            reg.latest_incoming = None;
            reg.latest_active = ActiveCallSnapshot::None;
        }

        if cx.try_global::<media_cache::MediaCache>().is_some() {
            media_cache::MediaCache::enqueue_external_drops_on_app(cx, doc_drops);
            media_cache::MediaCache::clear_on_app(cx);
            media_cache::MediaCache::flush_dropped_images(cx);
        }
        self.platform.set_unread_badge(0);
    }
}

/// Initialize the 10 scoped GPUI stores, GPU media cache, and global [`AppRegistry`].
pub fn init_app_registry(
    engine: Arc<ZaloEngine>,
    platform: Arc<PlatformServices>,
    display_info: DisplayInfo,
    cx: &mut App,
) -> AppRegistry {
    if cx.try_global::<media_cache::MediaCache>().is_none() {
        cx.set_global(media_cache::MediaCache::new());
    }

    let shell_settings = platform.load_shell_settings();
    let update_state = platform.updater().current_state();
    let conv_labels = engine.productivity().cached_labels().labels;
    let saved_packs = engine.stickers().saved_packs();
    let sticker_recent = engine.stickers().recent_stickers();
    let frames = Arc::clone(&engine.context().frames);
    let session_gen = engine.current_session_gen();
    let local_utc_offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);

    let initial_font = shell_settings.ui_font_family.clone();
    let initial_fmt_open = shell_settings.composer_fmt_open;
    let initial_default_style = shell_settings.composer_default_style.clone();
    let session = cx.new(|_| SessionStore::new(session_gen));
    let conversation = cx.new(|_| ConversationStore::new(conv_labels));
    let chat = cx.new(|_| ChatStore::new());
    let composer = cx.new(|_| {
        let mut c = ComposerStore::new();
        c.composer_fmt_open = initial_fmt_open;
        c.composer_fmt
            .apply_default_style_tokens(initial_default_style.as_deref());
        c
    });
    let info = cx.new(|_| InfoStore::new());
    let social = cx.new(|_| SocialStore::new());
    let picker = cx.new(|_| PickerStore::new(saved_packs, sticker_recent));
    let call = cx.new(|_| CallStore::new());
    let cache_dirs = (engine.media().files_dir(), engine.media().thumbs_dir());
    let overlay = cx.new(|_| {
        let mut o = OverlayStore::new();
        o.sync_dock_from_settings(&shell_settings);
        o.video_cache_dirs = cache_dirs;
        o
    });
    let mut initial_settings = SettingsStore::new(shell_settings, update_state);
    initial_settings.display_info = display_info.clone();
    let settings = cx.new(|_| initial_settings);
    let settings_write_tx = spawn_platform_persist_worker(Arc::clone(&platform));

    let registry = AppRegistry {
        session,
        conversation,
        chat,
        composer,
        info,
        social,
        picker,
        call,
        overlay,
        settings,
        engine,
        platform,
        settings_write_tx,
        frames,
        call_windows: Arc::new(Mutex::new(CallWindowRegistry::default())),
        display_info: Arc::new(Mutex::new(display_info)),
        clipboard: runtime::ClipboardSlot::new(),
        activity: ActivityClock::new(),
        local_utc_offset,
    };

    if let Some(fam) = initial_font {
        registry.register_custom_font_async(fam, cx);
    }
    actions::call_devices::sync_call_settings_to_engine(cx);

    cx.set_global(registry.clone());
    registry
}

/// Convenience free function delegating to [`AppRegistry::reset_session_stores`].
pub fn reset_session_stores(cx: &mut App) {
    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
        reg.reset_session_stores(cx);
    }
}

/// Convenience free function delegating to [`AppRegistry::live_frame`].
pub fn live_frame(cx: &App, slot: &str) -> Option<LiveFrame> {
    AppRegistry::try_get(cx).and_then(|reg| reg.live_frame(slot))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_clock_tracks_idle_and_resets_monotonically() {
        let t0 = Instant::now();
        let clock = ActivityClock::with_epoch(t0);
        assert_eq!(clock.idle_elapsed_at(t0), Duration::ZERO);
        assert_eq!(
            clock.idle_elapsed_at(t0 + Duration::from_secs(45)),
            Duration::from_secs(45)
        );

        // Touching at +45s resets elapsed idle time to 0.
        clock.touch_at(t0 + Duration::from_secs(45));
        assert_eq!(
            clock.idle_elapsed_at(t0 + Duration::from_secs(45)),
            Duration::ZERO
        );
        assert_eq!(
            clock.idle_elapsed_at(t0 + Duration::from_secs(60)),
            Duration::from_secs(15)
        );

        // Out-of-order earlier touch cannot regress the latest recorded timestamp.
        clock.touch_at(t0 + Duration::from_secs(10));
        assert_eq!(
            clock.idle_elapsed_at(t0 + Duration::from_secs(60)),
            Duration::from_secs(15)
        );
    }
}
