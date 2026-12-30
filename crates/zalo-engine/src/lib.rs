//! Layer-3 typed domain application engine (`zalo-engine`) for Zaly.
//!
//! Owns all Zalo session lifecycle, realtime WebSocket orchestration, background
//! sync pipeline, messaging, social, productivity, media, sticker, VoIP/RTC, and
//! diagnostic services without exposing raw `serde_json::Value` wire payloads in
//! its public API or holding global mutable session/cache statics.

#![deny(unsafe_code)]

pub mod calls;
pub mod context;
pub mod diagnostics;
pub mod event_bus;
pub mod media;
pub mod messaging;
pub mod productivity;
pub mod realtime;
pub mod session;
pub mod social;
pub mod stickers;
pub mod sync;
pub(crate) mod wire_mappers;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::Arc;

use zalo_domain::config::{ZaloCoreConfig, ZalyAppConfig};
use zalo_domain::model::auth::{AccountProfileSummary, AccountProfileTarget};
use zalo_domain::ports::platform::DiskSpacePort;

pub use calls::{CallsService, GroupCallStartRequest};
pub use context::{
    EngineContext, NoopDiskSpacePort, OaOldRequestOutcome, OldRequestOutcome, SessionGuard,
    WsCloseDiagnostic, WsOutFrame, WsOutSlot, WsOutTx, old_message_cmd, old_reaction_cmd,
};
pub use diagnostics::DiagnosticsService;
pub use event_bus::{EventBus, EventRx, EventTx};
pub use media::MediaService;
pub use messaging::{MessagingService, PinMessageInput};
pub use productivity::{CreatePollRequest, ProductivityService};
pub use realtime::RealtimeService;
pub use session::{QrStartInfo, SessionService};
pub use social::SocialService;
pub use stickers::StickersService;
pub use sync::SyncService;

/// Top-level composition facade owning an isolated [`EngineContext`] and exposing typed domain services.
#[derive(Clone)]
pub struct ZaloEngine {
    ctx: Arc<EngineContext>,
}

impl ZaloEngine {
    /// Construct a new [`ZaloEngine`] with an injected [`DiskSpacePort`] and explicit configs.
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

    /// Construct a new [`ZaloEngine`] scoped to a specific [`AccountProfileTarget`].
    pub fn new_with_profile(
        data_dir: PathBuf,
        disk_space: Arc<dyn DiskSpacePort>,
        core_config: ZaloCoreConfig,
        app_config: ZalyAppConfig,
        profile_target: AccountProfileTarget,
    ) -> Result<Self, String> {
        Ok(Self {
            ctx: Arc::new(EngineContext::new_with_profile(
                data_dir,
                disk_space,
                core_config,
                app_config,
                profile_target,
            )?),
        })
    }

    /// Construct a headless [`ZaloEngine`] backed by [`NoopDiskSpacePort`] and env configs.
    pub fn new_headless(data_dir: PathBuf) -> Result<Self, String> {
        Ok(Self {
            ctx: Arc::new(EngineContext::new_headless(data_dir)?),
        })
    }

    /// Construct a headless [`ZaloEngine`] scoped to a specific [`AccountProfileTarget`].
    pub fn new_headless_with_profile(
        data_dir: PathBuf,
        profile_target: AccountProfileTarget,
    ) -> Result<Self, String> {
        Ok(Self {
            ctx: Arc::new(EngineContext::new_headless_with_profile(
                data_dir,
                profile_target,
            )?),
        })
    }

    /// Construct a [`ZaloEngine`] forwarding emitted events to an existing external [`EventTx`].
    pub fn new_with_event_tx(data_dir: PathBuf, events: EventTx) -> Result<Self, String> {
        Ok(Self {
            ctx: Arc::new(EngineContext::new_with_event_tx(data_dir, events)?),
        })
    }

    /// Construct a [`ZaloEngine`] forwarding emitted events to an existing external [`EventTx`],
    /// scoped to a specific [`AccountProfileTarget`].
    pub fn new_with_event_tx_and_profile(
        data_dir: PathBuf,
        events: EventTx,
        profile_target: AccountProfileTarget,
    ) -> Result<Self, String> {
        Ok(Self {
            ctx: Arc::new(EngineContext::new_with_event_tx_and_profile(
                data_dir,
                events,
                profile_target,
            )?),
        })
    }

    /// Return the configured startup [`AccountProfileTarget`] for this engine instance.
    pub fn profile_target(&self) -> &AccountProfileTarget {
        &self.ctx.profile_target
    }

    /// Return the effective profile-scoped `session.json` path for this engine instance.
    pub fn session_path(&self) -> PathBuf {
        self.ctx.session_path()
    }

    /// List all non-secret account profiles registered in `<data_dir>/accounts.json`.
    pub fn registered_accounts(&self) -> Vec<AccountProfileSummary> {
        session::accounts::list_accounts(&self.ctx.data_dir)
    }

    /// Unload any cached local PP-OCRv5 model immediately to reclaim memory.
    pub fn unload_ocr_model(&self) -> bool {
        media::ocr::unload_ocr_model()
    }

    /// Unload the cached local PP-OCRv5 model if idle for at least `max_idle`.
    pub fn unload_ocr_model_if_idle(&self, max_idle: std::time::Duration) -> bool {
        media::ocr::unload_ocr_model_if_idle(max_idle)
    }

    /// Borrow the underlying shared [`EngineContext`].
    pub fn context(&self) -> &Arc<EngineContext> {
        &self.ctx
    }

    /// Claim the primary [`EventRx`] receiver from the internal [`EventBus`] (returns `None` if already claimed).
    pub fn take_events(&self) -> Option<EventRx> {
        self.ctx.event_bus.take_rx()
    }

    /// Clone the internal [`EventTx`] sender for forwarding OS shell events into [`EventBus`].
    pub fn events_tx(&self) -> EventTx {
        self.ctx.event_bus.sender()
    }

    /// Current monotonic session generation counter (bumped on login/logout/account switch).
    pub fn current_session_gen(&self) -> u64 {
        self.ctx.current_session_gen()
    }

    /// Clear all in-memory message, media, presence, sticker, emoji, and session caches on this engine instance.
    pub fn clear_all_caches(&self) {
        self.ctx.clear_all_caches();
    }

    /// Release free SQLite page/cache memory (`PRAGMA shrink_memory`) to trim idle RSS.
    pub fn shrink_db_memory(&self) {
        self.ctx.db.shrink_memory();
    }

    /// Update the active display language used for localized engine/RTC badges.
    pub fn set_lang(&self, lang: zalo_domain::i18n::Lang) {
        self.ctx.set_lang(lang);
    }

    /// Update the active Anti-Recall capture policy forwarded from account settings.
    pub fn set_anti_recall_policy(&self, policy: zalo_domain::model::settings::AntiRecallPolicy) {
        self.ctx.set_anti_recall_policy(policy);
    }

    /// Returns `true` when `bytes` has the Zaly AES-256-GCM account blob envelope header.
    pub fn is_encrypted_blob(bytes: &[u8]) -> bool {
        zalo_storage::vault::is_encrypted_blob(bytes)
    }

    /// Encrypt an account-scoped binary blob (e.g., custom wallpaper) using OS keyring Envelope Encryption.
    pub fn encrypt_account_blob(&self, purpose: &str, plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let uid = self
            .ctx
            .current_uid()
            .or_else(|| self.ctx.db.current_owner_uid())
            .ok_or_else(|| "no active authenticated account".to_string())?;
        let entry = self.ctx.active_keyring_entry_or_default(&uid);
        let mut master = zalo_storage::vault::try_load_or_create_master_key_for_entry(&entry)?;
        let res = zalo_storage::vault::encrypt_account_blob(&master, &uid, purpose, plaintext);
        master.fill(0);
        std::hint::black_box(&master);
        res
    }

    /// Decrypt an account-scoped binary blob previously created with [`Self::encrypt_account_blob`].
    pub fn decrypt_account_blob(&self, purpose: &str, blob: &[u8]) -> Result<Vec<u8>, String> {
        let uid = self
            .ctx
            .current_uid()
            .or_else(|| self.ctx.db.current_owner_uid())
            .ok_or_else(|| "no active authenticated account".to_string())?;
        let entry = self.ctx.active_keyring_entry_or_default(&uid);
        let mut master = zalo_storage::vault::try_load_or_create_master_key_for_entry(&entry)?;
        let res = zalo_storage::vault::decrypt_account_blob(&master, &uid, purpose, blob);
        master.fill(0);
        std::hint::black_box(&master);
        res
    }

    pub fn session(&self) -> SessionService {
        SessionService::new(Arc::clone(&self.ctx))
    }

    pub fn messaging(&self) -> MessagingService<'_> {
        MessagingService::new(&self.ctx)
    }

    pub fn social(&self) -> SocialService<'_> {
        SocialService::new(&self.ctx)
    }

    pub fn productivity(&self) -> ProductivityService<'_> {
        ProductivityService::new(&self.ctx)
    }

    pub fn media(&self) -> MediaService<'_> {
        MediaService::new(&self.ctx)
    }

    pub fn stickers(&self) -> StickersService<'_> {
        StickersService::new(&self.ctx)
    }

    pub fn sync(&self) -> SyncService<'_> {
        SyncService::new(&self.ctx)
    }

    pub fn realtime(&self) -> RealtimeService {
        RealtimeService::new(Arc::clone(&self.ctx))
    }

    pub fn calls(&self) -> CallsService<'_> {
        CallsService::new(&self.ctx)
    }

    pub fn diagnostics(&self) -> DiagnosticsService<'_> {
        DiagnosticsService::new(&self.ctx)
    }
}

pub use zalo_domain::paths::{data_dir_from, default_data_dir};
