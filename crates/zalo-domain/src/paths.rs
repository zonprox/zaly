//! Canonical on-disk paths for Zaly (`vn.muoi.zaly`).
//!
//! Single source of truth consumed by `zalo-storage`, `zalo-rtc`, `zalo-engine`,
//! and `zaly-platform`. Preserves exact backward compatibility with existing user data.

use std::path::{Path, PathBuf};

use crate::error::{DomainError, DomainResult};

/// Reverse-DNS application identifier used for data directories, D-Bus, and OS keyrings.
pub const APP_ID: &str = "vn.muoi.zaly";

/// Legacy keyring entry name cleaned up after migration to `master_key_v1`.
pub const LEGACY_KEYRING_USER: &str = "session";

/// Current keyring master key entry name.
pub const MASTER_KEY_ENTRY: &str = "master_key_v1";

/// Returns `true` when `p` is a non-empty POSIX-absolute path (starting with `/`).
fn is_posix_abs(p: &Path) -> bool {
    !p.as_os_str().is_empty() && p.to_string_lossy().starts_with('/')
}

/// Pure XDG / POSIX data directory resolution (`$XDG_DATA_HOME/vn.muoi.zaly` or
/// `$HOME/.local/share/vn.muoi.zaly`), testable without mutating process environment variables.
pub fn data_dir_from(
    xdg_data_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> DomainResult<PathBuf> {
    let base = xdg_data_home
        .filter(|p| is_posix_abs(p))
        .or_else(|| {
            home.filter(|p| is_posix_abs(p))
                .map(|h| h.join(".local").join("share"))
        })
        .ok_or_else(|| {
            DomainError::Config("cannot determine absolute XDG_DATA_HOME or HOME".into())
        })?;
    Ok(base.join(APP_ID))
}

/// Pure Windows data directory resolution (`%APPDATA%\vn.muoi.zaly`, `%LOCALAPPDATA%\vn.muoi.zaly`,
/// or `%USERPROFILE%\AppData\Roaming\vn.muoi.zaly`).
pub fn windows_data_dir_from(
    appdata: Option<PathBuf>,
    local_appdata: Option<PathBuf>,
    userprofile: Option<PathBuf>,
) -> DomainResult<PathBuf> {
    if let Some(p) = appdata
        .or(local_appdata)
        .filter(|p| !p.as_os_str().is_empty())
    {
        return Ok(p.join(APP_ID));
    }
    if let Some(h) = userprofile.filter(|p| !p.as_os_str().is_empty()) {
        return Ok(h.join("AppData").join("Roaming").join(APP_ID));
    }
    Err(DomainError::Config(
        "cannot determine APPDATA, LOCALAPPDATA, or USERPROFILE".into(),
    ))
}

/// Pure macOS data directory resolution (`~/Library/Application Support/vn.muoi.zaly`).
pub fn macos_data_dir_from(home: Option<PathBuf>) -> DomainResult<PathBuf> {
    let h = home
        .filter(|p| is_posix_abs(p))
        .ok_or_else(|| DomainError::Config("cannot determine absolute HOME".into()))?;
    Ok(h.join("Library").join("Application Support").join(APP_ID))
}

/// Resolve the OS-specific Zaly application data directory (`vn.muoi.zaly`).
pub fn default_data_dir() -> DomainResult<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        windows_data_dir_from(
            std::env::var_os("APPDATA").map(PathBuf::from),
            std::env::var_os("LOCALAPPDATA").map(PathBuf::from),
            std::env::var_os("USERPROFILE").map(PathBuf::from),
        )
    }
    #[cfg(target_os = "macos")]
    {
        macos_data_dir_from(std::env::var_os("HOME").map(PathBuf::from))
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let xdg = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        data_dir_from(xdg, home)
    }
}

/// Validate a raw account UID for safe path and keyring entry construction.
/// Rejects empty values, strings exceeding 64 bytes, path separators (`/`, `\`),
/// relative segments (`.`, `..`), and any non-ASCII-alphanumeric characters other than `_` and `-`.
pub fn validate_account_uid(uid: &str) -> Option<&str> {
    let uid = uid.trim();
    if uid.is_empty()
        || uid.len() > 64
        || !uid
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    Some(uid)
}

/// Validate and resolve the per-account directory `<data_dir>/accounts/<uid>`.
/// Returns `None` if `uid` is empty, exceeds 64 bytes, or contains path-unsafe characters.
pub fn account_dir(data_dir: &Path, uid: &str) -> Option<PathBuf> {
    validate_account_uid(uid).map(|clean| data_dir.join("accounts").join(clean))
}

/// Account-scoped SQLCipher database file `<data_dir>/accounts/<uid>/zaly.db`.
pub fn account_db_path(data_dir: &Path, uid: &str) -> Option<PathBuf> {
    account_dir(data_dir, uid).map(|dir| dir.join("zaly.db"))
}

/// Account-scoped media/file cache directory `<data_dir>/accounts/<uid>/files`.
pub fn account_files_dir(data_dir: &Path, uid: &str) -> Option<PathBuf> {
    account_dir(data_dir, uid).map(|dir| dir.join("files"))
}

/// Account-scoped thumbnail cache directory `<data_dir>/accounts/<uid>/thumbs`.
pub fn account_thumbs_dir(data_dir: &Path, uid: &str) -> Option<PathBuf> {
    account_dir(data_dir, uid).map(|dir| dir.join("thumbs"))
}

/// Multi-account profile registry file `<data_dir>/accounts.json`.
pub fn accounts_registry_path(data_dir: &Path) -> PathBuf {
    data_dir.join("accounts.json")
}

/// Advisory lock file protecting `<data_dir>/accounts.json` updates (`<data_dir>/accounts.lock`).
pub fn accounts_lock_path(data_dir: &Path) -> PathBuf {
    data_dir.join("accounts.lock")
}

/// Account-scoped encrypted session file `<data_dir>/accounts/<uid>/session.json`.
pub fn account_session_path(data_dir: &Path, uid: &str) -> Option<PathBuf> {
    account_dir(data_dir, uid).map(|dir| dir.join("session.json"))
}

/// Account-scoped persisted window geometry file `<data_dir>/accounts/<uid>/window-state.json`.
pub fn account_window_state_path(data_dir: &Path, uid: &str) -> Option<PathBuf> {
    account_dir(data_dir, uid).map(|dir| dir.join("window-state.json"))
}

/// Account-scoped single-instance IPC socket/lock `<data_dir>/accounts/<uid>/zaly.instance`.
pub fn account_instance_lock_path(data_dir: &Path, uid: &str) -> Option<PathBuf> {
    account_dir(data_dir, uid).map(|dir| dir.join("zaly.instance"))
}

/// Account-scoped OS keyring master key entry name (`master_key_v1_<uid>`).
pub fn account_keyring_entry(uid: &str) -> Option<String> {
    validate_account_uid(uid).map(|clean| format!("{MASTER_KEY_ENTRY}_{clean}"))
}

/// Encrypted session file `<data_dir>/session.json`.
pub fn session_path(data_dir: &Path) -> PathBuf {
    data_dir.join("session.json")
}

/// Shell preferences file `<data_dir>/shell-settings.json`.
pub fn shell_settings_path(data_dir: &Path) -> PathBuf {
    data_dir.join("shell-settings.json")
}

/// Persisted window geometry file `<data_dir>/window-state.json`.
pub fn window_state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("window-state.json")
}

/// Rotating application log file `<data_dir>/app.log`.
pub fn app_log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("app.log")
}

/// Rotating panic / crash diagnostic report `<data_dir>/crash.log`.
pub fn crash_log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("crash.log")
}

/// Shared thumbnail / emoji font directory `<data_dir>/thumbs`.
pub fn thumbs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("thumbs")
}

/// Bundled/compiled Zalo color emoji font `<data_dir>/thumbs/zalo-emoji-v3.ttf`.
pub fn emoji_font_path(data_dir: &Path) -> PathBuf {
    thumbs_dir(data_dir).join("zalo-emoji-v3.ttf")
}

/// Staged auto-updater directory `<data_dir>/updates`.
pub fn updates_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("updates")
}

/// Saved VoIP device preferences `<data_dir>/zcall-devices.json`.
pub fn call_device_prefs_path(data_dir: &Path) -> PathBuf {
    data_dir.join("zcall-devices.json")
}

/// Resolve custom sounds directory cleanly from an explicit override or OS data directories.
pub fn sounds_dir_from(
    override_dir: Option<PathBuf>,
    xdg_data_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> DomainResult<PathBuf> {
    if let Some(dir) = override_dir.filter(|p| !p.as_os_str().is_empty()) {
        if !dir.is_absolute() {
            return Err(DomainError::Config(
                "ZALY_SOUNDS_DIR must be an absolute path".into(),
            ));
        }
        return Ok(dir);
    }
    let base = xdg_data_home
        .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
        .or_else(|| {
            home.filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
                .map(|h| h.join(".local").join("share"))
        })
        .ok_or_else(|| {
            DomainError::Config("cannot determine absolute XDG_DATA_HOME or HOME for sounds".into())
        })?;
    Ok(base.join("zaly").join("sounds"))
}

/// Resolve `ZALO_USER_DATA` or XDG config fallback for call-engine metadata (`za-setup.json`).
pub fn call_engine_config_dir_from(
    zalo_user_data: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> DomainResult<PathBuf> {
    if let Some(dir) = zalo_user_data.filter(|p| !p.as_os_str().is_empty()) {
        if !dir.is_absolute() {
            return Err(DomainError::Config(
                "ZALO_USER_DATA must be an absolute path".into(),
            ));
        }
        return Ok(dir);
    }
    let base = xdg_config_home
        .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
        .or_else(|| {
            home.filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
                .map(|h| h.join(".config"))
        })
        .ok_or_else(|| {
            DomainError::Config(
                "cannot determine absolute XDG_CONFIG_HOME or HOME for call engine config".into(),
            )
        })?;
    Ok(base.join("ZaloData"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_prefers_xdg() {
        let p = data_dir_from(
            Some(PathBuf::from("/tmp/xdg")),
            Some(PathBuf::from("/home/u")),
        )
        .unwrap();
        assert_eq!(p, PathBuf::from("/tmp/xdg/vn.muoi.zaly"));
    }

    #[test]
    fn data_dir_falls_back_to_home() {
        let p = data_dir_from(None, Some(PathBuf::from("/home/u"))).unwrap();
        assert_eq!(p, PathBuf::from("/home/u/.local/share/vn.muoi.zaly"));
    }

    #[test]
    fn data_dir_requires_a_base() {
        assert!(data_dir_from(None, None).is_err());
        assert!(data_dir_from(Some(PathBuf::new()), Some(PathBuf::new())).is_err());
    }

    #[test]
    fn windows_and_macos_data_dirs_use_canonical_app_id() {
        assert_eq!(
            windows_data_dir_from(
                Some(PathBuf::from("C:\\Users\\u\\AppData\\Roaming")),
                None,
                None,
            )
            .unwrap(),
            PathBuf::from("C:\\Users\\u\\AppData\\Roaming").join("vn.muoi.zaly")
        );
        assert_eq!(
            windows_data_dir_from(None, None, Some(PathBuf::from("C:\\Users\\u"))).unwrap(),
            PathBuf::from("C:\\Users\\u")
                .join("AppData")
                .join("Roaming")
                .join("vn.muoi.zaly")
        );
        assert_eq!(
            macos_data_dir_from(Some(PathBuf::from("/Users/u"))).unwrap(),
            PathBuf::from("/Users/u/Library/Application Support/vn.muoi.zaly")
        );
    }

    #[test]
    fn account_dir_rejects_unsafe_uids() {
        let root = Path::new("/data/vn.muoi.zaly");
        assert_eq!(
            account_dir(root, "1638179590741156401"),
            Some(PathBuf::from(
                "/data/vn.muoi.zaly/accounts/1638179590741156401"
            ))
        );
        assert_eq!(
            account_db_path(root, "user_1-a"),
            Some(PathBuf::from(
                "/data/vn.muoi.zaly/accounts/user_1-a/zaly.db"
            ))
        );
        assert!(account_dir(root, "").is_none());
        assert!(account_dir(root, "../etc").is_none());
        assert!(account_dir(root, "a/b").is_none());
        assert!(account_dir(root, "a\\b").is_none());
        assert!(account_dir(root, "..").is_none());
        assert!(account_dir(root, ".").is_none());
        assert!(account_dir(root, &"a".repeat(65)).is_none());
    }

    #[test]
    fn multi_account_paths_and_traversal_guards() {
        let root = Path::new("/data/vn.muoi.zaly");
        assert_eq!(accounts_registry_path(root), root.join("accounts.json"));
        assert_eq!(accounts_lock_path(root), root.join("accounts.lock"));
        assert_eq!(
            account_session_path(root, "user_1-a"),
            Some(root.join("accounts").join("user_1-a").join("session.json"))
        );
        assert_eq!(
            account_window_state_path(root, "user_1-a"),
            Some(
                root.join("accounts")
                    .join("user_1-a")
                    .join("window-state.json")
            )
        );
        assert_eq!(
            account_instance_lock_path(root, "user_1-a"),
            Some(root.join("accounts").join("user_1-a").join("zaly.instance"))
        );
        assert_eq!(
            account_keyring_entry("user_1-a").as_deref(),
            Some("master_key_v1_user_1-a")
        );

        for bad_uid in ["", "   ", "..", ".", "../evil", "a/b", "a\\b", "uid space"] {
            assert!(account_session_path(root, bad_uid).is_none());
            assert!(account_window_state_path(root, bad_uid).is_none());
            assert!(account_instance_lock_path(root, bad_uid).is_none());
            assert!(account_keyring_entry(bad_uid).is_none());
        }
    }

    #[test]
    fn standard_file_paths_match_spec() {
        let root = Path::new("/data/vn.muoi.zaly");
        assert_eq!(session_path(root), root.join("session.json"));
        assert_eq!(shell_settings_path(root), root.join("shell-settings.json"));
        assert_eq!(window_state_path(root), root.join("window-state.json"));
        assert_eq!(app_log_path(root), root.join("app.log"));
        assert_eq!(crash_log_path(root), root.join("crash.log"));
        assert_eq!(
            emoji_font_path(root),
            root.join("thumbs").join("zalo-emoji-v3.ttf")
        );
        assert_eq!(updates_dir(root), root.join("updates"));
    }

    #[test]
    fn data_dir_rejects_relative_xdg_and_relative_home() {
        assert!(matches!(
            data_dir_from(Some(PathBuf::from("relative/xdg")), None),
            Err(DomainError::Config(_))
        ));
        assert!(matches!(
            data_dir_from(None, Some(PathBuf::from("relative/home"))),
            Err(DomainError::Config(_))
        ));
        assert!(matches!(
            macos_data_dir_from(Some(PathBuf::from("relative/home"))),
            Err(DomainError::Config(_))
        ));
        // Relative XDG_DATA_HOME is ignored per XDG spec when an absolute HOME is present.
        assert_eq!(
            data_dir_from(
                Some(PathBuf::from("relative/xdg")),
                Some(PathBuf::from("/home/u")),
            )
            .unwrap(),
            PathBuf::from("/home/u/.local/share/vn.muoi.zaly")
        );
    }

    #[test]
    fn sounds_and_call_engine_dirs_fail_closed_on_missing_or_relative_paths() {
        let abs_home = if cfg!(windows) {
            PathBuf::from("C:\\home\\u")
        } else {
            PathBuf::from("/home/u")
        };
        let abs_sounds = if cfg!(windows) {
            PathBuf::from("C:\\opt\\zaly\\sounds")
        } else {
            PathBuf::from("/opt/zaly/sounds")
        };
        let abs_xdg_cfg = if cfg!(windows) {
            PathBuf::from("C:\\home\\u\\.xdg-config")
        } else {
            PathBuf::from("/home/u/.xdg-config")
        };

        assert!(matches!(
            sounds_dir_from(None, None, None),
            Err(DomainError::Config(_))
        ));
        assert!(matches!(
            sounds_dir_from(None, Some(PathBuf::from("rel/xdg")), None),
            Err(DomainError::Config(_))
        ));
        assert!(matches!(
            sounds_dir_from(None, None, Some(PathBuf::from("rel/home"))),
            Err(DomainError::Config(_))
        ));
        assert!(matches!(
            sounds_dir_from(
                Some(PathBuf::from("rel/sounds")),
                None,
                Some(abs_home.clone())
            ),
            Err(DomainError::Config(_))
        ));
        assert_eq!(
            sounds_dir_from(Some(abs_sounds.clone()), None, None).unwrap(),
            abs_sounds
        );
        assert_eq!(
            sounds_dir_from(None, Some(PathBuf::from("rel/xdg")), Some(abs_home.clone())).unwrap(),
            abs_home
                .join(".local")
                .join("share")
                .join("zaly")
                .join("sounds")
        );

        assert!(matches!(
            call_engine_config_dir_from(None, None, None),
            Err(DomainError::Config(_))
        ));
        assert!(matches!(
            call_engine_config_dir_from(None, Some(PathBuf::from("rel/cfg")), None),
            Err(DomainError::Config(_))
        ));
        assert!(matches!(
            call_engine_config_dir_from(None, None, Some(PathBuf::from("rel/home"))),
            Err(DomainError::Config(_))
        ));
        assert!(matches!(
            call_engine_config_dir_from(
                Some(PathBuf::from("rel/zalo")),
                None,
                Some(abs_home.clone())
            ),
            Err(DomainError::Config(_))
        ));
        assert_eq!(
            call_engine_config_dir_from(None, Some(abs_xdg_cfg.clone()), Some(abs_home)).unwrap(),
            abs_xdg_cfg.join("ZaloData")
        );
    }
}
