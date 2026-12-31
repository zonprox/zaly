//! Cross-platform OS shell integration, system tray, notifications, sound playback,
//! process initialization, and auto-updater for Zaly.
//!
//! All state is instance-owned inside [`PlatformServices`] (zero mutable global singletons
//! for settings, notification filters, or event sinks).

#![deny(unsafe_code)]

pub mod app_identity;
pub mod autostart;
pub mod clipboard;
pub mod dock_badge;
pub mod emoji_font;
pub mod fs_stats;
pub mod hotkey_probe;
pub mod memory;
pub mod notification;
pub mod ocr;
pub mod os_auth;
pub mod paths;
pub mod process;
pub mod screenshot;
pub mod settings;
pub mod single_instance;
pub mod sound;
pub mod tray;
pub mod updater;
pub mod window_theme;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use zalo_domain::config::{ZaloCoreConfig, ZalyAppConfig};
use zalo_domain::error::DomainResult;
use zalo_domain::events::SystemEvent;
use zalo_domain::i18n::Lang;
use zalo_domain::model::auth::{AccountProfileTarget, TrayAccountEntry};
use zalo_domain::model::settings::{
    ShellSettings, ShellSettingsPatch, StartupWindowPlan, UpdateRelease, UpdateState,
};
use zalo_domain::ports::platform::{
    DiskSpacePort, DiskSpaceStats, IncomingNotification, MemoryTrimPort, NotificationPort,
    PlatformShell, SoundItem, SoundPort, UpdaterPort,
};

pub use fs_stats::PlatformDiskSpace;
pub use memory::PlatformMemoryTrim;
pub use notification::IncomingCallAlert;

/// Startup grace window (ms) to suppress spurious tray/SNI menu activation echoes on launch.
pub const STARTUP_GRACE_MS: i64 = 1_500;

/// Callback sink invoked when the OS shell (tray or notification) emits a [`SystemEvent`].
pub type ShellEventSink = Arc<dyn Fn(SystemEvent) + Send + Sync>;

/// Check whether `now_ms` falls within [`STARTUP_GRACE_MS`] of `boot_ms`.
pub fn in_startup_grace(boot_ms: i64, now_ms: i64) -> bool {
    if boot_ms <= 0 || now_ms < boot_ms {
        return false;
    }
    now_ms - boot_ms < STARTUP_GRACE_MS
}

fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Instance-owned OS platform services container implementing all domain platform ports.
pub struct PlatformServices {
    data_dir: PathBuf,
    profile_target: AccountProfileTarget,
    app_config: ZalyAppConfig,
    core_config: ZaloCoreConfig,
    active_uid: Mutex<Option<String>>,
    settings: Arc<Mutex<ShellSettings>>,
    unread: Arc<AtomicI64>,
    quitting: Arc<AtomicBool>,
    boot_ms: AtomicI64,
    tray: tray::TrayHandle,
    dock_badge: dock_badge::DockBadgePublisher,
    notifications: notification::NotificationService,
    sound: sound::SoundService,
    updater: updater::UpdaterService,
    event_sink: Arc<Mutex<Option<ShellEventSink>>>,
    pending_activation_token: Mutex<Option<String>>,
}

impl std::fmt::Debug for PlatformServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlatformServices")
            .field("data_dir", &self.data_dir)
            .field("profile_target", &self.profile_target)
            .field("app_config", &self.app_config)
            .field("core_config", &self.core_config)
            .finish_non_exhaustive()
    }
}

impl PlatformServices {
    /// Construct [`PlatformServices`] from pre-parsed domain configuration structs.
    pub fn new(app_config: ZalyAppConfig, core_config: ZaloCoreConfig) -> Self {
        Self::with_data_dir(paths::shell_data_dir(), app_config, core_config)
    }

    /// Construct [`PlatformServices`] reading configuration from the process environment.
    pub fn from_env() -> Self {
        Self::new(ZalyAppConfig::from_env(), ZaloCoreConfig::from_env())
    }

    /// Construct [`PlatformServices`] rooted at an explicit `data_dir` (ideal for tests and DI).
    pub fn with_data_dir(
        data_dir: PathBuf,
        app_config: ZalyAppConfig,
        core_config: ZaloCoreConfig,
    ) -> Self {
        Self::with_data_dir_and_profile(
            data_dir,
            AccountProfileTarget::PrimaryOrDefault,
            app_config,
            core_config,
        )
    }

    /// Construct [`PlatformServices`] scoped to a specific [`AccountProfileTarget`].
    pub fn with_data_dir_and_profile(
        data_dir: PathBuf,
        profile: AccountProfileTarget,
        app_config: ZalyAppConfig,
        core_config: ZaloCoreConfig,
    ) -> Self {
        let initial_uid = profile
            .account_uid()
            .and_then(paths::validate_account_uid)
            .map(str::to_string);
        let mut initial_settings = match initial_uid.as_deref() {
            Some(uid) => settings::load_account_settings(&data_dir, uid),
            None => settings::load_shell_settings(&data_dir),
        };
        autostart::reconcile_autostart(&mut initial_settings);
        let settings = Arc::new(Mutex::new(initial_settings));
        let unread = Arc::new(AtomicI64::new(0));
        let quitting = Arc::new(AtomicBool::new(false));
        let tray = tray::TrayHandle::new(
            Arc::clone(&unread),
            Arc::clone(&quitting),
            Arc::clone(&settings),
        );
        if let Some(ref uid) = initial_uid {
            tray.set_current_uid(Some(uid));
        }
        let sound = sound::SoundService::from_configs(&app_config, &core_config);
        let updater = updater::UpdaterService::new(&data_dir, &app_config);
        Self {
            data_dir,
            profile_target: profile,
            app_config,
            core_config,
            active_uid: Mutex::new(initial_uid),
            settings,
            unread,
            quitting,
            boot_ms: AtomicI64::new(0),
            tray,
            dock_badge: dock_badge::DockBadgePublisher::new(),
            notifications: notification::NotificationService::new(),
            sound,
            updater,
            event_sink: Arc::new(Mutex::new(None)),
            pending_activation_token: Mutex::new(None),
        }
    }

    /// Register a callback sink for OS shell events (`tray` clicks, notification actions).
    pub fn set_event_sink(&self, sink: ShellEventSink) {
        if let Ok(mut guard) = self.event_sink.lock() {
            *guard = Some(sink);
        }
    }

    fn event_callback(&self) -> ShellEventSink {
        let sink = Arc::clone(&self.event_sink);
        Arc::new(move |ev| {
            if let Ok(guard) = sink.lock()
                && let Some(cb) = guard.as_ref()
            {
                cb(ev);
            }
        })
    }

    /// Initialize bundled sounds, emoji assets, XDG `.desktop` identity, and system tray.
    pub fn install(&self) {
        self.note_boot();
        self.sound.prepare();
        emoji_font::ensure_bundled_emoji_assets_in(&self.data_dir);
        app_identity::ensure_installed(self.app_config.no_desktop_install);
        self.tray.install(self.event_callback());
    }

    pub fn note_boot(&self) {
        self.boot_ms.store(unix_ms(), Ordering::SeqCst);
    }

    /// Store the latest Wayland `xdg_activation_v1` token received from a notification click.
    pub fn store_activation_token(&self, token: String) {
        let trimmed = token.trim();
        if !trimmed.is_empty()
            && let Ok(mut g) = self.pending_activation_token.lock()
        {
            *g = Some(trimmed.to_string());
        }
    }

    /// Take and consume any pending Wayland `xdg_activation_v1` token before focusing the window.
    pub fn take_activation_token(&self) -> Option<String> {
        self.pending_activation_token
            .lock()
            .ok()
            .and_then(|mut g| g.take())
    }

    /// Synchronize native OS titlebar appearance (Windows DWM dark mode & caption colors).
    pub fn sync_native_window_theme(&self, is_dark: bool, caption_rgb: u32, text_rgb: u32) {
        window_theme::sync_native_window_theme(is_dark, caption_rgb, text_rgb);
    }

    pub fn boot_ms(&self) -> i64 {
        self.boot_ms.load(Ordering::SeqCst)
    }

    pub fn startup_grace_active(&self) -> bool {
        in_startup_grace(self.boot_ms.load(Ordering::SeqCst), unix_ms())
    }

    pub fn mark_quitting(&self) {
        self.quitting.store(true, Ordering::SeqCst);
    }

    pub fn is_quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn app_config(&self) -> &ZalyAppConfig {
        &self.app_config
    }

    pub fn core_config(&self) -> &ZaloCoreConfig {
        &self.core_config
    }

    pub fn updater(&self) -> &updater::UpdaterService {
        &self.updater
    }

    pub fn sound_service(&self) -> &sound::SoundService {
        &self.sound
    }

    fn effective_window_profile(&self) -> AccountProfileTarget {
        match &self.profile_target {
            AccountProfileTarget::Account(_) => self.profile_target.clone(),
            AccountProfileTarget::AddAccountStaging => {
                if let Ok(guard) = self.active_uid.lock()
                    && let Some(uid) = guard.as_deref()
                {
                    AccountProfileTarget::Account(uid.to_string())
                } else {
                    AccountProfileTarget::AddAccountStaging
                }
            }
            AccountProfileTarget::PrimaryOrDefault => AccountProfileTarget::PrimaryOrDefault,
        }
    }

    pub fn profile_target(&self) -> &AccountProfileTarget {
        &self.profile_target
    }

    pub fn startup_window_plan(&self) -> StartupWindowPlan {
        settings::startup_window_plan_for_profile(&self.data_dir, &self.profile_target)
    }

    pub fn saved_chat_window_size(&self) -> (f64, f64, bool) {
        let (_, w, h, maximized) = self.saved_chat_window_bounds();
        (w, h, maximized)
    }

    pub fn saved_chat_window_bounds(&self) -> (Option<(f64, f64)>, f64, f64, bool) {
        settings::saved_chat_window_bounds_for_profile(
            &self.data_dir,
            &self.effective_window_profile(),
        )
    }

    pub fn effective_download_dir(&self) -> PathBuf {
        settings::effective_download_dir(&self.load_shell_settings())
    }

    pub fn ensure_emoji_font_bytes(&self) -> Option<Vec<u8>> {
        emoji_font::ensure_zalo_emoji_font_bytes(Some(&self.data_dir))
    }

    /// Bind or clear the active authenticated account for per-account shell settings isolation.
    pub fn set_active_account(&self, uid: Option<&str>) -> ShellSettings {
        let clean_uid = uid.and_then(paths::validate_account_uid);
        if let Ok(mut guard) = self.active_uid.lock() {
            *guard = clean_uid.map(str::to_string);
        }
        self.tray.set_current_uid(clean_uid);
        let next = match clean_uid {
            Some(id) => settings::load_account_settings(&self.data_dir, id),
            None => settings::load_shell_settings(&self.data_dir),
        };
        if let Ok(mut guard) = self.settings.lock() {
            *guard = next.clone();
        }
        next
    }

    /// Display a critical incoming call desktop notification with Answer/Decline buttons.
    pub fn notify_incoming_call(&self, alert: IncomingCallAlert) {
        let lang = Lang::from_code(&self.load_shell_settings().lang);
        self.notifications
            .notify_incoming_call(lang, alert, self.event_callback());
    }

    /// Dismiss any active incoming call notification banner.
    pub fn close_incoming_call_notification(&self) {
        self.notifications.close_incoming_call_notification();
    }

    /// Open a URL or path with the OS default handler.
    pub fn open_external(&self, target: &str) -> std::io::Result<()> {
        open::that(target)
    }

    fn apply_side_effects(&self, patch: &ShellSettingsPatch, merged: &ShellSettings) {
        if patch.ringtone.is_some() {
            self.sound.sync_ringtone_setting(&merged.ringtone);
        }
        if patch.sound.is_some() && !merged.sound {
            self.sound.stop_ringtone_loop();
        }
        if patch.lang.is_some() {
            self.tray.request_rebuild_menu();
        }
        if patch.autostart.is_some() {
            autostart::sync_autostart(merged.autostart);
        }
    }
}

impl DiskSpacePort for PlatformServices {
    fn disk_space_of(&self, path: &Path) -> DiskSpaceStats {
        fs_stats::disk_space_of(path)
    }
}

impl MemoryTrimPort for PlatformServices {
    fn purge_allocator_memory(&self) {
        memory::purge_allocator_memory();
    }
}

impl NotificationPort for PlatformServices {
    fn notify_incoming(&self, msg: IncomingNotification) {
        let cfg = self.load_shell_settings();
        let focused = self.window_focused();
        self.notifications
            .notify_incoming(&cfg, focused, &msg, &self.sound, self.event_callback());
    }

    fn dismiss_read_threads(&self, thread_ids: &[String]) {
        self.notifications.dismiss_read_threads(thread_ids);
    }
}

impl SoundPort for PlatformServices {
    fn sounds_dir(&self) -> PathBuf {
        self.sound.sounds_dir()
    }

    fn list_sounds(&self, prefix: &str, lang: zalo_domain::i18n::Lang) -> Vec<SoundItem> {
        self.sound.list_sounds(prefix, lang)
    }

    fn play_notification(&self, settings: &ShellSettings) {
        self.sound.play_notification(settings);
    }

    fn play_preview(&self, file_name: &str) {
        self.sound.play_preview(file_name);
    }

    fn start_ringtone_loop(&self, settings: &ShellSettings) {
        self.sound.start_ringtone_loop(settings);
    }

    fn stop_ringtone_loop(&self) {
        self.sound.stop_ringtone_loop();
    }
}

impl PlatformShell for PlatformServices {
    fn tray_available(&self) -> bool {
        self.tray.tray_available()
    }

    fn set_unread_badge(&self, total: i64) {
        self.tray.set_unread(total);
        self.dock_badge.ensure_publisher(Arc::clone(&self.unread));
    }

    fn set_tray_accounts(&self, accounts: &[TrayAccountEntry]) {
        self.tray.set_accounts(accounts.to_vec());
    }

    fn set_window_focused(&self, focused: bool) {
        self.tray.set_window_focused(focused);
    }

    fn window_focused(&self) -> bool {
        self.tray.window_focused()
    }

    fn load_shell_settings(&self) -> ShellSettings {
        self.settings.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn update_shell_settings(&self, patch: &ShellSettingsPatch) -> ShellSettings {
        let merged = {
            let current = self.load_shell_settings();
            current.apply_patch(patch)
        };
        settings::save_shell_settings(&self.data_dir, &merged);
        if let Ok(uid_guard) = self.active_uid.lock()
            && let Some(uid) = uid_guard.as_deref()
        {
            settings::save_account_settings(&self.data_dir, uid, &merged);
        }
        if let Ok(mut guard) = self.settings.lock() {
            *guard = merged.clone();
        }
        self.apply_side_effects(patch, &merged);
        merged
    }

    fn save_window_geometry(&self, width: f64, height: f64, maximized: bool) {
        self.save_window_bounds(0.0, 0.0, width, height, 1.0, maximized);
    }

    fn save_window_bounds(
        &self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        scale: f64,
        maximized: bool,
    ) {
        settings::save_window_bounds_for_profile(
            &self.data_dir,
            &self.effective_window_profile(),
            x,
            y,
            width,
            height,
            scale,
            maximized,
        );
    }

    fn saved_chat_window_bounds(&self) -> (Option<(f64, f64)>, f64, f64, bool) {
        PlatformServices::saved_chat_window_bounds(self)
    }
}

impl UpdaterPort for PlatformServices {
    fn current_state(&self) -> UpdateState {
        self.updater.current_state()
    }

    fn check_for_updates(&self) -> DomainResult<Option<UpdateRelease>> {
        self.updater.check_for_updates()
    }

    fn download_update(&self, release: &UpdateRelease) -> DomainResult<PathBuf> {
        self.updater.download_update(release)
    }

    fn apply_and_restart(&self, release: &UpdateRelease, staged_path: &Path) -> DomainResult<()> {
        self.updater.apply_and_restart(release, staged_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "zaly-platform-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn startup_grace_only_when_boot_noted() {
        assert!(!in_startup_grace(0, 100));
        assert!(!in_startup_grace(0, i64::MAX / 2));
        assert!(in_startup_grace(1_000, 1_000 + STARTUP_GRACE_MS - 1));
        assert!(!in_startup_grace(1_000, 1_000 + STARTUP_GRACE_MS));
    }

    #[test]
    fn startup_grace_survives_clock_noise() {
        assert!(!in_startup_grace(2_000, 1_000));
    }

    #[test]
    fn platform_services_persists_settings_and_window_geometry_without_globals() {
        let dir = temp_dir("svc");
        let svc = PlatformServices::with_data_dir(
            dir.clone(),
            ZalyAppConfig::default(),
            ZaloCoreConfig::default(),
        );
        let updated = svc.update_shell_settings(&ShellSettingsPatch {
            theme: Some("light".into()),
            lang: Some("en".into()),
            ..Default::default()
        });
        assert_eq!(updated.theme, "light");
        assert_eq!(updated.lang, "en");
        assert_eq!(settings::load_shell_settings(&dir).theme, "light");

        svc.save_window_geometry(1280.0, 820.0, false);
        assert_eq!(svc.saved_chat_window_size(), (1280.0, 820.0, false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn platform_services_implements_all_domain_ports() {
        let dir = temp_dir("ports");
        let svc = PlatformServices::with_data_dir(
            dir.clone(),
            ZalyAppConfig::default(),
            ZaloCoreConfig::default(),
        );
        assert!(svc.disk_space_of(&dir).total_bytes > 0);
        svc.purge_allocator_memory();
        assert!(!svc.tray_available());
        svc.set_window_focused(false);
        assert!(!svc.window_focused());
        svc.dismiss_read_threads(&[]);
        svc.dismiss_read_threads(&["thread_1".into()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn platform_services_profile_scopes_window_bounds_and_tray_accounts() {
        let dir = temp_dir("profile");
        let acc_dir = paths::account_dir(&dir, "acct_b").unwrap();
        std::fs::create_dir_all(&acc_dir).unwrap();
        std::fs::write(
            paths::account_session_path(&dir, "acct_b").unwrap(),
            r#"{"uid":"acct_b","cookies":"c=2"}"#,
        )
        .unwrap();

        let svc = PlatformServices::with_data_dir_and_profile(
            dir.clone(),
            AccountProfileTarget::Account("acct_b".into()),
            ZalyAppConfig::default(),
            ZaloCoreConfig::default(),
        );
        assert!(svc.startup_window_plan().has_saved_session);
        svc.save_window_bounds(120.0, 80.0, 1024.0, 700.0, 1.0, false);
        assert_eq!(
            svc.saved_chat_window_bounds(),
            (Some((120.0, 80.0)), 1024.0, 700.0, false)
        );
        assert!(!paths::window_state_path(&dir).exists());

        let accounts = vec![TrayAccountEntry {
            uid: "acct_b".into(),
            label: "Bob".into(),
            is_current: true,
            is_running: true,
        }];
        svc.set_tray_accounts(&accounts);
        assert_eq!(svc.tray.accounts(), accounts);

        let staging = PlatformServices::with_data_dir_and_profile(
            dir.clone(),
            AccountProfileTarget::AddAccountStaging,
            ZalyAppConfig::default(),
            ZaloCoreConfig::default(),
        );
        assert!(!staging.startup_window_plan().has_saved_session);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
