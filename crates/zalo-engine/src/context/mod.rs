//! Shared instance-owned runtime context (`EngineContext`) for `zalo-engine`.
//!
//! Holds per-engine SQLite store, Zalo protocol session state, HTTP client,
//! realtime WebSocket command sender, RTC managers, `EventBus`, and all bounded
//! domain caches (with zero global mutable statics).

mod caches;
mod rtc_host;
mod ws_catchup;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use serde_json::Value;
use tokio::sync::{mpsc, watch};
use zalo_domain::config::{ZaloCoreConfig, ZalyAppConfig};
use zalo_domain::events::DomainEvent;
use zalo_domain::i18n::Lang;
use zalo_domain::model::auth::AccountProfileTarget;
use zalo_domain::model::call::VideoEffectsConfig;
use zalo_domain::model::settings::AntiRecallPolicy;
use zalo_domain::ports::platform::{DiskSpacePort, DiskSpaceStats};
use zalo_protocol::auth::qr::HttpClient;
use zalo_protocol::auth::webqr::WebQrCookieJar;
use zalo_protocol::context::{Context, PC_USER_AGENT, create_pc_context};
use zalo_rtc::{CallManager, FrameHub, GroupManager, RtcHost};
use zalo_storage::Db;

use crate::event_bus::{EventBus, EventTx};
use crate::media::capture_worker::CaptureWorkerState;
use crate::media::http_pool::MediaHttpPool;
use crate::media::image_fetch::ImageFetchCache;
use crate::messaging::cache::MessagingCaches;
use crate::social::presence::PresenceCaches;
use crate::stickers::cache::StickerCaches;
use crate::sync::manager::SyncManager;

pub(crate) use rtc_host::GuardedRtcHost;
pub use ws_catchup::{OaOldRequestOutcome, OldRequestOutcome, old_message_cmd, old_reaction_cmd};

/// Outgoing WebSocket command frame `(cmd, sub, json_body)`.
pub type WsOutFrame = (u16, u8, String);
pub type WsOutTx = mpsc::UnboundedSender<WsOutFrame>;
pub type WsOutSlot = Arc<Mutex<Option<WsOutTx>>>;

pub(crate) type FriendsCacheEntry = (Instant, Vec<Value>);
pub(crate) type FriendsRawCache = Arc<Mutex<Option<FriendsCacheEntry>>>;

pub(crate) const MAX_SEEN_REACTION_ACTIONS: usize = 512;

/// Fallback [`DiskSpacePort`] when no OS-specific adapter is injected (e.g. headless tests).
#[derive(Debug, Default)]
pub struct NoopDiskSpacePort;

impl DiskSpacePort for NoopDiskSpacePort {
    fn disk_space_of(&self, _path: &Path) -> DiskSpaceStats {
        DiskSpaceStats::default()
    }
}

/// Snapshot of the active account session & DB generation to guard background tasks
/// against cross-account leakage across rapid logout/re-login races.
#[derive(Clone, Debug)]
pub struct SessionGuard {
    pub session_gen: u64,
    pub db_gen: u64,
    pub uid: Option<String>,
    pub had_db_owner: bool,
}

#[derive(Clone)]
pub(crate) struct SessionParts {
    pub ctx: Context,
    pub uid: String,
    pub secret: String,
    pub imei: String,
    pub cookies: String,
}

#[derive(Default, Debug)]
pub(crate) struct LiveState {
    pub running_gen: Option<u64>,
    pub next_gen: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionRenewalState {
    pub(crate) refresh_token: Option<String>,
    pub(crate) session_end_ts: Option<i64>,
    pub(crate) last_renew_at: Option<i64>,
}

/// Structured diagnostics for the most recent WebSocket close frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WsCloseDiagnostic {
    pub code: u16,
    pub reason: String,
    pub at_ms: i64,
}

#[derive(Default)]
pub(crate) struct AliasCacheState {
    pub(crate) key: String,
    pub(crate) fetched_at: Option<Instant>,
    pub(crate) map: HashMap<String, String>,
}

/// Central instance-owned runtime state shared across all `zalo-engine` domain services.
#[derive(Clone)]
pub struct EngineContext {
    pub data_dir: PathBuf,
    pub profile_target: AccountProfileTarget,
    pub(crate) active_keyring_entry: Arc<Mutex<Option<String>>>,
    pub db: Db,
    pub(crate) ctx: Arc<Mutex<Context>>,
    pub(crate) cookies: Arc<Mutex<String>>,
    pub(crate) webqr_jar: WebQrCookieJar,
    pub(crate) service_map: Arc<Mutex<Value>>,
    pub(crate) zpw_ws: Arc<Mutex<Vec<String>>>,
    pub event_bus: Arc<EventBus>,
    pub disk_space: Arc<dyn DiskSpacePort>,
    pub core_config: ZaloCoreConfig,
    pub app_config: ZalyAppConfig,
    pub(crate) sync: Arc<SyncManager>,
    pub frames: Arc<FrameHub>,
    pub call: Arc<CallManager>,
    pub group: Arc<GroupManager>,
    pub(crate) client: Arc<Mutex<Option<HttpClient>>>,
    pub(crate) poll_cancel: Arc<AtomicBool>,
    pub(crate) qr_generation: Arc<AtomicU64>,
    pub(crate) session_gen: Arc<AtomicU64>,
    pub(crate) renewal_gen: Arc<AtomicU64>,
    pub(crate) renewal_state: Arc<Mutex<SessionRenewalState>>,
    pub(crate) last_ws_close: Arc<Mutex<Option<WsCloseDiagnostic>>>,
    pub(crate) last_status: Arc<Mutex<zalo_domain::model::auth::QrState>>,
    pub(crate) typing_last: Arc<Mutex<HashMap<String, Instant>>>,
    pub(crate) old_msg_req_last: Arc<Mutex<HashMap<u16, Instant>>>,
    pub(crate) oa_ws_queues: Arc<Mutex<Vec<(u16, u8)>>>,
    pub(crate) ws_queue_subs: Arc<Mutex<HashMap<u16, u8>>>,
    pub(crate) old_react_req_last: Arc<Mutex<HashMap<u16, Instant>>>,
    pub(crate) group_hist_cool: Arc<Mutex<HashMap<String, Instant>>>,
    pub(crate) pending_group_gaps: Arc<Mutex<HashMap<String, i64>>>,
    pub(crate) ws_out: WsOutSlot,
    pub(crate) live_state: Arc<Mutex<LiveState>>,
    pub(crate) live_gen_tx: watch::Sender<u64>,
    pub(crate) upload_waiters: Arc<Mutex<HashMap<String, tokio::sync::oneshot::Sender<String>>>>,
    pub(crate) group_enrich_cool: Arc<Mutex<HashMap<String, Instant>>>,
    pub(crate) friends_raw_cache: FriendsRawCache,
    pub(crate) friends_rate_limit_until: Arc<Mutex<Option<Instant>>>,
    pub(crate) friends_fetch_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) onlines_cache: Arc<Mutex<Option<(Instant, Vec<String>)>>>,
    pub(crate) board_migrated: Arc<AtomicBool>,
    pub(crate) gid_migrated_key: Arc<Mutex<String>>,
    pub(crate) oa_upgraded_key: Arc<Mutex<String>>,
    pub(crate) alias_cache: Arc<Mutex<AliasCacheState>>,
    pub(crate) alias_fetch_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) media_download_locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    pub(crate) link_sem: Arc<tokio::sync::Semaphore>,
    pub(crate) seen_reaction_actions:
        Arc<Mutex<(VecDeque<String>, std::collections::HashSet<String>)>>,
    pub(crate) friends_event_last: Arc<Mutex<Option<Instant>>>,
    pub(crate) pin_event_last: Arc<Mutex<HashMap<String, Instant>>>,
    pub(crate) group_info_invalidated_last: Arc<Mutex<HashMap<String, Instant>>>,
    pub(crate) pin_lock: Arc<tokio::sync::Mutex<()>>,
    pub(crate) lang: Arc<AtomicU8>,
    pub(crate) anti_recall_policy: Arc<Mutex<AntiRecallPolicy>>,
    pub(crate) capture_worker: Arc<Mutex<CaptureWorkerState>>,
    pub msg_caches: Arc<MessagingCaches>,
    pub presence_caches: Arc<PresenceCaches>,
    pub image_fetch_cache: Arc<ImageFetchCache>,
    pub sticker_caches: Arc<StickerCaches>,
    pub(crate) http_pool: Arc<MediaHttpPool>,
    pub(crate) clock_offset_ms: Arc<AtomicI64>,
    pub(crate) auto_delete_ttls: Arc<Mutex<HashMap<String, i64>>>,
    pub(crate) call_noise_suppression: Arc<AtomicBool>,
    pub(crate) call_video_effects: Arc<Mutex<VideoEffectsConfig>>,
    pub(crate) audio_test:
        Arc<Mutex<Option<Arc<zalo_media::audio::test_session::AudioTestSession>>>>,
    pub(crate) audio_test_seq: Arc<AtomicU64>,
    pub(crate) cam_preview: Arc<Mutex<Option<crate::calls::CameraPreviewHandle>>>,
    pub(crate) cam_preview_seq: Arc<AtomicU64>,
    pub(crate) cam_preview_lifecycle: Arc<Mutex<()>>,
}

impl EngineContext {
    /// Construct a new [`EngineContext`] with its own internal [`EventBus`].
    pub fn new(
        data_dir: PathBuf,
        disk_space: Arc<dyn DiskSpacePort>,
        core_config: ZaloCoreConfig,
        app_config: ZalyAppConfig,
    ) -> Result<Self, String> {
        Self::new_with_profile(
            data_dir,
            disk_space,
            core_config,
            app_config,
            AccountProfileTarget::PrimaryOrDefault,
        )
    }

    /// Construct a new [`EngineContext`] scoped to a specific [`AccountProfileTarget`].
    pub fn new_with_profile(
        data_dir: PathBuf,
        disk_space: Arc<dyn DiskSpacePort>,
        core_config: ZaloCoreConfig,
        app_config: ZalyAppConfig,
        profile_target: AccountProfileTarget,
    ) -> Result<Self, String> {
        Self::build(
            data_dir,
            Arc::new(EventBus::new()),
            disk_space,
            core_config,
            app_config,
            profile_target,
        )
    }

    /// Construct a headless [`EngineContext`] using [`NoopDiskSpacePort`] and env configs.
    pub fn new_headless(data_dir: PathBuf) -> Result<Self, String> {
        Self::new_headless_with_profile(data_dir, AccountProfileTarget::PrimaryOrDefault)
    }

    /// Construct a headless [`EngineContext`] scoped to a specific [`AccountProfileTarget`].
    pub fn new_headless_with_profile(
        data_dir: PathBuf,
        profile_target: AccountProfileTarget,
    ) -> Result<Self, String> {
        Self::build(
            data_dir,
            Arc::new(EventBus::new()),
            Arc::new(NoopDiskSpacePort),
            ZaloCoreConfig::from_env(),
            ZalyAppConfig::from_env(),
            profile_target,
        )
    }

    /// Construct an [`EngineContext`] forwarding events into an existing external channel.
    pub fn new_with_event_tx(data_dir: PathBuf, events: EventTx) -> Result<Self, String> {
        Self::new_with_event_tx_and_profile(
            data_dir,
            events,
            AccountProfileTarget::PrimaryOrDefault,
        )
    }

    /// Construct an [`EngineContext`] forwarding events into an existing external channel,
    /// scoped to a specific [`AccountProfileTarget`].
    pub fn new_with_event_tx_and_profile(
        data_dir: PathBuf,
        events: EventTx,
        profile_target: AccountProfileTarget,
    ) -> Result<Self, String> {
        Self::build(
            data_dir,
            Arc::new(EventBus::with_sender(events)),
            Arc::new(NoopDiskSpacePort),
            ZaloCoreConfig::from_env(),
            ZalyAppConfig::from_env(),
            profile_target,
        )
    }

    fn build(
        data_dir: PathBuf,
        event_bus: Arc<EventBus>,
        disk_space: Arc<dyn DiskSpacePort>,
        core_config: ZaloCoreConfig,
        app_config: ZalyAppConfig,
        profile_target: AccountProfileTarget,
    ) -> Result<Self, String> {
        std::fs::create_dir_all(&data_dir)
            .map_err(|e| format!("failed to create data dir {}: {e}", data_dir.display()))?;
        zalo_storage::vault::harden_data_dir(&data_dir);
        let resolved_target =
            crate::session::accounts::resolve_target_account(&data_dir, &profile_target)?;
        let (db, initial_keyring_entry) = if let Some((uid, keyring_entry)) = resolved_target {
            let d = Db::open_for_account_with_keyring_entry(&data_dir, &uid, &keyring_entry)?;
            d.backfill_fts5_background();
            (d, Some(keyring_entry))
        } else {
            (Db::open(&data_dir)?, None)
        };
        let mut ctx = create_pc_context(None);
        ctx.imei = Some(zalo_protocol::utils::new_imei(PC_USER_AGENT));
        let initial_lang =
            std::fs::read_to_string(zalo_domain::paths::shell_settings_path(&data_dir))
                .ok()
                .and_then(|s| {
                    serde_json::from_str::<zalo_domain::model::settings::ShellSettings>(&s).ok()
                })
                .map(|cfg| Lang::from_code(&cfg.lang))
                .unwrap_or(Lang::Vi);
        let frames = Arc::new(FrameHub::new());
        let (live_gen_tx, _) = watch::channel(0u64);
        let initial_noise_suppression = app_config.call_noise_suppression_override.unwrap_or(true);
        Ok(Self {
            data_dir,
            profile_target,
            active_keyring_entry: Arc::new(Mutex::new(initial_keyring_entry)),
            db,
            ctx: Arc::new(Mutex::new(ctx)),
            cookies: Arc::new(Mutex::new(String::new())),
            webqr_jar: WebQrCookieJar::new(),
            service_map: Arc::new(Mutex::new(Value::Null)),
            zpw_ws: Arc::new(Mutex::new(Vec::new())),
            event_bus,
            disk_space,
            core_config,
            app_config,
            sync: Arc::new(SyncManager::default()),
            frames: frames.clone(),
            call: Arc::new(CallManager::new(frames.clone())),
            group: Arc::new(GroupManager::new(frames)),
            client: Arc::new(Mutex::new(None)),
            poll_cancel: Arc::new(AtomicBool::new(false)),
            qr_generation: Arc::new(AtomicU64::new(0)),
            session_gen: Arc::new(AtomicU64::new(1)),
            renewal_gen: Arc::new(AtomicU64::new(0)),
            renewal_state: Arc::new(Mutex::new(SessionRenewalState::default())),
            last_ws_close: Arc::new(Mutex::new(None)),
            last_status: Arc::new(Mutex::new(zalo_domain::model::auth::QrState::default())),
            typing_last: Arc::new(Mutex::new(HashMap::new())),
            old_msg_req_last: Arc::new(Mutex::new(HashMap::new())),
            oa_ws_queues: Arc::new(Mutex::new(Vec::new())),
            ws_queue_subs: Arc::new(Mutex::new(HashMap::new())),
            old_react_req_last: Arc::new(Mutex::new(HashMap::new())),
            group_hist_cool: Arc::new(Mutex::new(HashMap::new())),
            pending_group_gaps: Arc::new(Mutex::new(HashMap::new())),
            ws_out: Arc::new(Mutex::new(None)),
            live_state: Arc::new(Mutex::new(LiveState::default())),
            live_gen_tx,
            upload_waiters: Arc::new(Mutex::new(HashMap::new())),
            group_enrich_cool: Arc::new(Mutex::new(HashMap::new())),
            friends_raw_cache: Arc::new(Mutex::new(None)),
            friends_rate_limit_until: Arc::new(Mutex::new(None)),
            friends_fetch_lock: Arc::new(tokio::sync::Mutex::new(())),
            onlines_cache: Arc::new(Mutex::new(None)),
            board_migrated: Arc::new(AtomicBool::new(false)),
            gid_migrated_key: Arc::new(Mutex::new(String::new())),
            oa_upgraded_key: Arc::new(Mutex::new(String::new())),
            alias_cache: Arc::new(Mutex::new(AliasCacheState::default())),
            alias_fetch_lock: Arc::new(tokio::sync::Mutex::new(())),
            media_download_locks: Arc::new(Mutex::new(HashMap::new())),
            link_sem: Arc::new(tokio::sync::Semaphore::new(4)),
            seen_reaction_actions: Arc::new(Mutex::new((
                VecDeque::new(),
                std::collections::HashSet::new(),
            ))),
            friends_event_last: Arc::new(Mutex::new(None)),
            pin_event_last: Arc::new(Mutex::new(HashMap::new())),
            group_info_invalidated_last: Arc::new(Mutex::new(HashMap::new())),
            pin_lock: Arc::new(tokio::sync::Mutex::new(())),
            lang: Arc::new(AtomicU8::new(u8::from(initial_lang == Lang::En))),
            anti_recall_policy: Arc::new(Mutex::new(AntiRecallPolicy::default())),
            capture_worker: Arc::new(Mutex::new(CaptureWorkerState::default())),
            msg_caches: Arc::new(MessagingCaches::new()),
            presence_caches: Arc::new(PresenceCaches::new()),
            image_fetch_cache: Arc::new(ImageFetchCache::new()),
            sticker_caches: Arc::new(StickerCaches::new()),
            http_pool: Arc::new(MediaHttpPool::new()),
            clock_offset_ms: Arc::new(AtomicI64::new(0)),
            auto_delete_ttls: Arc::new(Mutex::new(HashMap::new())),
            call_noise_suppression: Arc::new(AtomicBool::new(initial_noise_suppression)),
            call_video_effects: Arc::new(Mutex::new(VideoEffectsConfig::default())),
            audio_test: Arc::new(Mutex::new(None)),
            audio_test_seq: Arc::new(AtomicU64::new(0)),
            cam_preview: Arc::new(Mutex::new(None)),
            cam_preview_seq: Arc::new(AtomicU64::new(0)),
            cam_preview_lifecycle: Arc::new(Mutex::new(())),
        })
    }

    pub fn set_lang(&self, lang: Lang) {
        self.lang
            .store(u8::from(lang == Lang::En), Ordering::Relaxed);
    }

    pub fn lang(&self) -> Lang {
        if self.lang.load(Ordering::Relaxed) != 0 {
            Lang::En
        } else {
            Lang::Vi
        }
    }

    pub fn set_anti_recall_policy(&self, policy: AntiRecallPolicy) {
        if let Ok(mut g) = self.anti_recall_policy.lock() {
            *g = policy;
        }
    }

    pub fn anti_recall_policy(&self) -> AntiRecallPolicy {
        self.anti_recall_policy
            .lock()
            .map(|g| *g)
            .unwrap_or_default()
    }

    pub fn current_session_gen(&self) -> u64 {
        self.session_gen.load(Ordering::SeqCst)
    }

    pub fn bump_session_gen(&self) -> u64 {
        self.session_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn session_guard(&self) -> SessionGuard {
        let uid = self.current_uid().or_else(|| self.db.current_owner_uid());
        self.session_guard_for_uid(uid)
    }

    pub fn session_guard_for_uid(&self, uid: Option<String>) -> SessionGuard {
        let db_owner = self.db.current_owner_uid();
        SessionGuard {
            session_gen: self.current_session_gen(),
            db_gen: self.db.current_db_gen(),
            had_db_owner: uid.is_some() || db_owner.is_some(),
            uid: uid.or(db_owner),
        }
    }

    pub fn check_session_guard(&self, guard: &SessionGuard) -> bool {
        if self.current_session_gen() != guard.session_gen
            || self.db.current_db_gen() != guard.db_gen
        {
            return false;
        }
        let cur_uid = self.current_uid().or_else(|| self.db.current_owner_uid());
        match (&guard.uid, &cur_uid) {
            (Some(exp), Some(cur)) => exp == cur,
            (Some(_), None) => false,
            (None, Some(_)) => !guard.had_db_owner,
            (None, None) => true,
        }
    }

    pub fn current_uid(&self) -> Option<String> {
        self.ctx
            .lock()
            .ok()
            .and_then(|c| c.uid.clone())
            .filter(|u| !u.trim().is_empty())
    }

    /// Return the active account's private data directory (`accounts/<uid>`), failing closed
    /// when no authenticated UID is active.
    pub fn try_account_data_dir(&self) -> Result<PathBuf, String> {
        let uid = self
            .current_uid()
            .or_else(|| self.db.current_owner_uid())
            .ok_or_else(|| "no active authenticated account".to_string())?;
        zalo_storage::account_dir(&self.data_dir, &uid)
            .ok_or_else(|| "no active authenticated account".to_string())
    }

    /// Return the active account's thumbnail cache directory (`accounts/<uid>/thumbs`),
    /// failing closed when no authenticated UID is active.
    pub fn try_account_thumbs_dir(&self) -> Result<PathBuf, String> {
        Ok(self.try_account_data_dir()?.join("thumbs"))
    }

    /// Return the active account's file storage directory (`accounts/<uid>/files`),
    /// failing closed when no authenticated UID is active.
    pub fn try_account_files_dir(&self) -> Result<PathBuf, String> {
        Ok(self.try_account_data_dir()?.join("files"))
    }

    /// Account-scoped data directory; never falls back to root `data_dir` when unauthenticated.
    pub fn account_data_dir(&self) -> PathBuf {
        self.try_account_data_dir()
            .unwrap_or_else(|_| self.data_dir.join(".unauthenticated-unreachable"))
    }

    /// Display image cache directory scoped to the active account (`accounts/<uid>/thumbs`).
    pub fn account_thumbs_dir(&self) -> PathBuf {
        self.account_data_dir().join("thumbs")
    }

    /// Local file/media store directory scoped to the active account (`accounts/<uid>/files`).
    pub fn account_files_dir(&self) -> PathBuf {
        self.account_data_dir().join("files")
    }

    pub fn ws_ready(&self) -> bool {
        self.ws_out.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    pub fn sync_pinned_flags(&self, pin_ids: &[String]) {
        self.db.sync_pinned_flags(pin_ids);
    }

    pub fn sync_hidden_flags(&self, hidden_ids: &[String]) {
        self.db.sync_hidden_flags(hidden_ids);
    }

    pub fn is_group(&self, tid: &str) -> bool {
        let tid = tid.trim();
        if tid.is_empty() || tid == "0" {
            return false;
        }
        if self.db.is_conversation_group(tid) {
            return true;
        }
        let g_pref = format!("g{tid}");
        self.msg_caches
            .aux_thread_cache
            .lock()
            .ok()
            .is_some_and(|aux| aux.pin_ids.iter().any(|p| p == &g_pref))
    }

    /// Update estimated `server_ts_ms - local_ts_ms` clock skew from an authoritative server timestamp.
    pub(crate) fn calibrate_server_clock(&self, server_ts_ms: i64) {
        if !(1_600_000_000_000..=4_100_000_000_000).contains(&server_ts_ms) {
            return;
        }
        let local_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        if local_ms <= 0 {
            return;
        }
        let offset = server_ts_ms.saturating_sub(local_ms);
        // Ignore implausible >30-day skew samples (e.g. historical replay frames).
        const MAX_PLAUSIBLE_SKEW_MS: i64 = 30 * 24 * 3600 * 1000;
        if offset.abs() <= MAX_PLAUSIBLE_SKEW_MS {
            self.clock_offset_ms.store(offset, Ordering::Relaxed);
        }
    }

    /// Return current wall-clock milliseconds adjusted by the latest server clock skew.
    pub(crate) fn server_now_millis(&self) -> i64 {
        let local_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        local_ms.saturating_add(self.clock_offset_ms.load(Ordering::Relaxed))
    }

    /// Replace the cached per-thread disappearing-message TTL map (`ms`).
    pub(crate) fn set_auto_delete_ttls(&self, map: &HashMap<String, i64>) {
        if let Ok(mut g) = self.auto_delete_ttls.lock() {
            g.clear();
            for (k, &v) in map {
                if v > 0 {
                    g.insert(k.clone(), v);
                }
            }
        }
    }

    /// Update a single thread's disappearing-message TTL (`0` clears it).
    pub(crate) fn set_thread_ttl_ms(&self, thread_id: &str, ttl_ms: i64) {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return;
        }
        if let Ok(mut g) = self.auto_delete_ttls.lock() {
            if ttl_ms > 0 {
                g.insert(tid.to_string(), ttl_ms);
            } else {
                g.remove(tid);
            }
        }
    }

    /// Return the cached disappearing-message TTL (`ms`) for `thread_id`, or `0` if disabled.
    pub(crate) fn thread_ttl_ms(&self, thread_id: &str) -> i64 {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return 0;
        }
        self.auto_delete_ttls
            .lock()
            .ok()
            .and_then(|g| g.get(tid).copied())
            .unwrap_or(0)
            .max(0)
    }

    /// Return the personal My Documents (`send2me_id`) conversation ID if present in settings or local DB.
    pub fn send2me_id(&self) -> Option<String> {
        if let Some(id) = self
            .db
            .setting("send2me_id")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != "0")
        {
            return Some(id);
        }
        self.db
            .conversations()
            .into_iter()
            .filter(|r| {
                let id = r.id.trim();
                r.conv_type == "cloud" && !id.is_empty() && id != "0"
            })
            .max_by_key(|r| {
                (
                    !crate::social::resolve::looks_like_global_id(r.id.trim()),
                    r.last_ts,
                )
            })
            .map(|r| r.id.trim().to_string())
    }

    /// Return `true` when `thread_id` refers to the active account's My Documents conversation.
    pub fn is_cloud_thread(&self, thread_id: &str) -> bool {
        let tid = thread_id.trim();
        if tid.is_empty() || tid == "0" {
            return false;
        }
        if self.send2me_id().as_deref() == Some(tid) {
            return true;
        }
        self.current_uid().as_deref() == Some(tid)
    }

    pub fn emit(&self, event: DomainEvent) {
        self.event_bus.emit(event);
    }

    pub(crate) fn lock<T>(m: &Mutex<T>) -> Result<MutexGuard<'_, T>, String> {
        m.lock().map_err(|e| format!("internal lock poisoned: {e}"))
    }

    pub(crate) fn cancel_flag(&self) -> bool {
        self.poll_cancel.load(Ordering::SeqCst)
    }

    pub(crate) fn set_cancel(&self, v: bool) {
        self.poll_cancel.store(v, Ordering::SeqCst);
    }

    pub(crate) fn next_qr_generation(&self) -> u64 {
        self.qr_generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn current_qr_generation(&self) -> u64 {
        self.qr_generation.load(Ordering::SeqCst)
    }

    pub fn begin_live(&self) -> Option<u64> {
        let mut st = Self::lock(&self.live_state).ok()?;
        if st.running_gen.is_some() {
            return None;
        }
        st.next_gen += 1;
        let g = st.next_gen;
        st.running_gen = Some(g);
        let _ = self.live_gen_tx.send(g);
        Some(g)
    }

    pub fn stop_live(&self) {
        if let Ok(mut st) = Self::lock(&self.live_state) {
            st.next_gen += 1;
            st.running_gen = None;
            let _ = self.live_gen_tx.send(st.next_gen);
        }
        self.clear_ws_out();
    }

    pub fn end_live(&self, generation: u64) {
        if let Ok(mut st) = Self::lock(&self.live_state)
            && st.running_gen == Some(generation)
        {
            st.running_gen = None;
        }
    }

    pub fn current_live_generation(&self) -> u64 {
        Self::lock(&self.live_state)
            .map(|st| st.running_gen.unwrap_or(st.next_gen))
            .unwrap_or(0)
    }

    pub(crate) fn subscribe_live_gen(&self) -> watch::Receiver<u64> {
        self.live_gen_tx.subscribe()
    }

    /// Cookieless HTTP client enforcing HTTPS + media host allowlist across redirects.
    pub fn cookieless_http_client(&self) -> Result<HttpClient, String> {
        self.http_pool.media_download()
    }

    /// Authenticated Zalo API HTTP client (cookie jar disabled; callers supply explicit session
    /// cookies and redirects are restricted to trusted Zalo HTTPS hosts).
    pub(crate) fn api_http_client(&self) -> Result<HttpClient, String> {
        let mut slot = Self::lock(&self.client)?;
        if let Some(c) = slot.as_ref() {
            return Ok(c.clone());
        }
        let c = zalo_protocol::auth::qr::qr_http_client().map_err(|e| e.to_string())?;
        *slot = Some(c.clone());
        Ok(c)
    }

    pub(crate) fn session_parts(&self) -> Result<SessionParts, String> {
        let ctx = Self::lock(&self.ctx)?.clone();
        let secret = ctx.secret_key.clone().unwrap_or_default();
        if secret.is_empty() {
            return Err("not logged in".into());
        }
        let uid = ctx.uid.clone().unwrap_or_default();
        let imei = ctx.imei.clone().unwrap_or_default();
        let cookies = Self::lock(&self.cookies)?.clone();
        Ok(SessionParts {
            ctx,
            uid,
            secret,
            imei,
            cookies,
        })
    }

    pub(crate) fn service_map_value(&self) -> Value {
        self.service_map
            .lock()
            .map(|g| g.clone())
            .unwrap_or(Value::Null)
    }

    pub(crate) fn clear_session_state(&self) -> Result<(), String> {
        self.bump_session_gen();
        self.renewal_gen.fetch_add(1, Ordering::SeqCst);
        {
            let mut ctx = Self::lock(&self.ctx)?;
            ctx.uid = None;
            ctx.secret_key = None;
        }
        *Self::lock(&self.cookies)? = String::new();
        *Self::lock(&self.service_map)? = Value::Null;
        if let Ok(mut rs) = self.renewal_state.lock() {
            *rs = SessionRenewalState::default();
        }
        if let Ok(mut ws_close) = self.last_ws_close.lock() {
            *ws_close = None;
        }
        self.zpw_ws
            .lock()
            .map_err(|e| format!("zpw_ws lock poisoned: {e}"))?
            .clear();
        self.webqr_jar.clear_cookies();
        self.set_last_status(zalo_domain::model::auth::QrState::default());
        // Clear any pending incoming 1-on-1 call after session_parts are wiped (zero network spawn).
        if let Some(inc) = self.call.incoming() {
            let host: Arc<dyn RtcHost> = Arc::new(self.clone());
            zalo_rtc::one_to_one::decline(&host, &self.call, inc.call_id);
        }
        self.stop_device_tests();
        if let Ok(mut g) = self.call_video_effects.lock() {
            *g = VideoEffectsConfig::default();
        }
        self.call_noise_suppression.store(
            self.app_config
                .call_noise_suppression_override
                .unwrap_or(true),
            Ordering::Relaxed,
        );
        self.reset_account_caches();
        Ok(())
    }

    /// Stop any active pre-call audio test session or settings camera preview.
    pub fn stop_device_tests(&self) {
        if let Ok(mut slot) = self.audio_test.lock()
            && let Some(sess) = slot.take()
        {
            drop(slot);
            sess.stop();
        }
        let _lifecycle = self
            .cam_preview_lifecycle
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.stop_camera_preview_inner();
    }

    pub(crate) fn stop_camera_preview_inner(&self) {
        self.cam_preview_seq.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut slot) = self.cam_preview.lock()
            && let Some(handle) = slot.take()
        {
            drop(slot);
            handle.stop_and_join();
        }
        self.frames.clear("settings-cam-preview");
    }

    pub(crate) fn set_active_keyring_entry(&self, entry: Option<String>) {
        if let Ok(mut g) = self.active_keyring_entry.lock() {
            *g = entry;
        }
    }

    pub(crate) fn active_keyring_entry_or_default(&self, uid: &str) -> String {
        if let Ok(g) = self.active_keyring_entry.lock()
            && let Some(entry) = g.as_ref().filter(|s| !s.trim().is_empty())
        {
            return entry.clone();
        }
        let reg = crate::session::accounts::read_accounts_registry(&self.data_dir);
        if let Some(found) = reg.accounts.iter().find(|a| a.uid == uid.trim()) {
            return found.keyring_entry.clone();
        }
        if crate::session::read_session_at(&crate::session::session_path(&self.data_dir))
            .is_some_and(|s| s.uid.trim() == uid.trim())
        {
            return zalo_domain::paths::MASTER_KEY_ENTRY.to_string();
        }
        let is_primary = matches!(self.profile_target, AccountProfileTarget::PrimaryOrDefault)
            && reg.accounts.is_empty();
        crate::session::accounts::account_keyring_entry(uid, is_primary)
            .unwrap_or_else(|_| zalo_domain::paths::MASTER_KEY_ENTRY.to_string())
    }

    pub fn session_path(&self) -> PathBuf {
        if let Some(uid) = self.current_uid().or_else(|| self.db.current_owner_uid()) {
            let entry = self.active_keyring_entry_or_default(&uid);
            if let Ok(p) =
                crate::session::accounts::session_path_for_account(&self.data_dir, &uid, &entry)
            {
                return p;
            }
        }
        match &self.profile_target {
            AccountProfileTarget::Account(uid) => {
                let entry = self.active_keyring_entry_or_default(uid);
                crate::session::accounts::session_path_for_account(&self.data_dir, uid, &entry)
                    .unwrap_or_else(|_| crate::session::session_path(&self.data_dir))
            }
            AccountProfileTarget::AddAccountStaging => {
                self.data_dir.join("accounts").join(".staging-session.json")
            }
            AccountProfileTarget::PrimaryOrDefault => crate::session::session_path(&self.data_dir),
        }
    }
}
