//! Platform shell, OS diagnostics, notifications, sound playback, and auto-updater ports.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::DomainResult;
use crate::i18n::Lang;
use crate::model::auth::TrayAccountEntry;
use crate::model::settings::{ShellSettings, ShellSettingsPatch, UpdateRelease, UpdateState};

/// Filesystem disk capacity statistics `(total_bytes, free_bytes)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSpaceStats {
    pub total_bytes: u64,
    pub free_bytes: u64,
}

/// OS filesystem free/total space query port (replaces direct `libc::statvfs` / Win32 FFI).
pub trait DiskSpacePort: Send + Sync {
    fn disk_space_of(&self, path: &Path) -> DiskSpaceStats;
}

/// OS allocator memory trim port (`mi_collect` / `malloc_trim`).
pub trait MemoryTrimPort: Send + Sync {
    fn purge_allocator_memory(&self);
}

/// Incoming message metadata passed to the desktop notification filter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomingNotification {
    pub thread_id: String,
    pub thread_name: String,
    pub sender: String,
    pub text: String,
    pub is_group: bool,
    pub mine: bool,
    pub muted: bool,
    #[serde(default)]
    pub is_active_chat: bool,
}

/// Filtered desktop notification ready for OS dispatch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationRequest {
    pub title: String,
    pub body: String,
    pub thread_id: String,
    pub dbus_id: u32,
    pub is_summary: bool,
}

/// Desktop notification dispatch port.
pub trait NotificationPort: Send + Sync {
    fn notify_incoming(&self, msg: IncomingNotification);
    fn dismiss_read_threads(&self, _thread_ids: &[String]) {}
}

/// Available notification or ringtone audio file entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoundItem {
    pub file: String,
    pub name: String,
}

/// Notification & ringtone audio playback port.
pub trait SoundPort: Send + Sync {
    fn sounds_dir(&self) -> PathBuf;
    fn list_sounds(&self, prefix: &str, lang: Lang) -> Vec<SoundItem>;
    fn play_notification(&self, settings: &ShellSettings);
    fn play_preview(&self, file_name: &str);
    fn start_ringtone_loop(&self, settings: &ShellSettings);
    fn stop_ringtone_loop(&self);
}

/// OS shell integration port (tray, dock badge, autostart, settings persistence).
pub trait PlatformShell: Send + Sync {
    fn tray_available(&self) -> bool;
    fn set_unread_badge(&self, total: i64);
    fn set_tray_accounts(&self, _accounts: &[TrayAccountEntry]) {}
    fn set_window_focused(&self, focused: bool);
    fn window_focused(&self) -> bool;
    fn load_shell_settings(&self) -> ShellSettings;
    fn update_shell_settings(&self, patch: &ShellSettingsPatch) -> ShellSettings;
    fn save_window_geometry(&self, width: f64, height: f64, maximized: bool);
    fn save_window_bounds(
        &self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        scale: f64,
        maximized: bool,
    ) {
        let _ = (x, y, scale);
        self.save_window_geometry(width, height, maximized);
    }
    fn saved_chat_window_bounds(&self) -> (Option<(f64, f64)>, f64, f64, bool) {
        (None, 1180.0, 780.0, false)
    }
}

/// Self-update check, download, signature verification, and install port.
pub trait UpdaterPort: Send + Sync {
    fn current_state(&self) -> UpdateState;
    fn check_for_updates(&self) -> DomainResult<Option<UpdateRelease>>;
    fn download_update(&self, release: &UpdateRelease) -> DomainResult<PathBuf>;
    fn apply_and_restart(&self, release: &UpdateRelease, staged_path: &Path) -> DomainResult<()>;
}
