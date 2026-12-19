//! Unread count badge on Linux dock/taskbar icons via `com.canonical.Unity.LauncherEntry`.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

/// App identity — must match `.desktop` id, `StartupWMClass`, and window WM_CLASS/app_id.
pub const DESKTOP_ID: &str = "zaly.desktop";
/// Bus name owned by the dock (Dash-to-Dock/Ubuntu Dock) while alive.
pub const UNITY_NAME: &str = "com.canonical.Unity";
/// D-Bus interface for Unity LauncherEntry updates.
pub const IFACE: &str = "com.canonical.Unity.LauncherEntry";
/// Unread polling cadence — matches tray bake tick frequency.
pub const POLL: Duration = Duration::from_millis(400);

/// App URI for `app_uri` — Dash-to-Dock strips the scheme and keys by this suffix.
pub fn app_uri() -> String {
    format!("application://{DESKTOP_ID}")
}

/// Signal object path: base + pid (digits only for snapd `unity7` AppArmor safety).
pub fn object_path() -> String {
    format!("/com/canonical/unity/launcherentry/{}", std::process::id())
}

/// Count state for properties: clamp >= 0, `count-visible` only when > 0.
pub fn badge_state(count: i64) -> (i64, bool) {
    let c = count.max(0);
    (c, c > 0)
}

/// Emit only when count changes from the last emission (`None` = never emitted).
pub fn should_emit(last: Option<i64>, count: i64) -> bool {
    last != Some(count)
}

/// Resync predicate: non-empty new owner means a dock just claimed the name.
pub fn resync_needed(new_owner: &str) -> bool {
    !new_owner.is_empty()
}

/// Instance-owned dock badge publisher.
#[derive(Debug, Default)]
pub struct DockBadgePublisher {
    started: AtomicBool,
}

impl DockBadgePublisher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start the publisher background threads lazily (once per instance).
    pub fn ensure_publisher(&self, unread: Arc<AtomicI64>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        #[cfg(target_os = "linux")]
        {
            if !linux::start(unread) {
                self.started.store(false, Ordering::SeqCst);
            }
        }
        #[cfg(target_os = "macos")]
        macos::start(unread);
        #[cfg(target_os = "windows")]
        windows::start(unread);
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let _ = unread;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_uri_matches_desktop_id() {
        assert_eq!(app_uri(), "application://zaly.desktop");
        let key = app_uri().replace("application://", "");
        assert_eq!(key, DESKTOP_ID);
    }

    #[test]
    fn object_path_is_apparmor_safe() {
        let path = object_path();
        let base = "/com/canonical/unity/launcherentry/";
        assert!(path.starts_with(base));
        let suffix = &path[base.len()..];
        assert!(!suffix.is_empty());
        assert!(suffix.chars().all(|c| c.is_ascii_digit()), "{path}");
    }

    #[test]
    fn badge_state_clamps_and_hides_zero() {
        assert_eq!(badge_state(0), (0, false));
        assert_eq!(badge_state(-5), (0, false));
        assert_eq!(badge_state(1), (1, true));
        assert_eq!(badge_state(42), (42, true));
        assert_eq!(badge_state(i64::MAX), (i64::MAX, true));
    }

    #[test]
    fn should_emit_dedupes_and_syncs_initial() {
        assert!(should_emit(None, 0));
        assert!(should_emit(None, 3));
        assert!(should_emit(Some(0), 1));
        assert!(!should_emit(Some(3), 3));
        assert!(!should_emit(Some(0), 0));
        assert!(should_emit(Some(3), 0));
    }

    #[test]
    fn resync_only_when_owner_gained() {
        assert!(resync_needed(":1.42"));
        assert!(!resync_needed(""));
    }
}
