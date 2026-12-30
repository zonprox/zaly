//! Canonical OS paths for Zaly (`vn.muoi.zaly`).
//!
//! Consumes and re-exports [`zalo_domain::paths`] as the single source of truth.

use std::path::PathBuf;

pub use zalo_domain::paths::{
    APP_ID, LEGACY_KEYRING_USER, MASTER_KEY_ENTRY, account_db_path, account_dir, account_files_dir,
    account_instance_lock_path, account_keyring_entry, account_session_path, account_thumbs_dir,
    account_window_state_path, accounts_lock_path, accounts_registry_path, app_log_path,
    call_device_prefs_path, call_engine_config_dir_from, crash_log_path, data_dir_from,
    default_data_dir, emoji_font_path, macos_data_dir_from, session_path, shell_settings_path,
    sounds_dir_from, thumbs_dir, updates_dir, validate_account_uid, window_state_path,
    windows_data_dir_from,
};

/// Resolve the OS-specific Zaly data directory, falling back to a CSPRNG-suffixed `0700`
/// directory verified for EUID ownership (never a shared predictable `/tmp/zaly`) when OS
/// environment variables are absent.
pub fn shell_data_dir() -> PathBuf {
    if let Ok(dir) = default_data_dir() {
        let _ = crate::process::harden_data_dir(&dir);
        return dir;
    }
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && crate::process::verify_private_dir(p).is_ok())
        .unwrap_or_else(std::env::temp_dir);

    for _ in 0..8 {
        let suffix = crate::process::random_hex_128()
            .unwrap_or_else(|_| format!("fallback-{}", std::process::id()));
        let dir = base.join(format!("zaly-private-{suffix}"));
        #[cfg(unix)]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(not(unix))]
        let builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        match builder.create(&dir) {
            Ok(()) => {
                if crate::process::verify_private_dir(&dir).is_ok() {
                    return dir;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => break,
        }
    }
    base.join(format!("zaly-private-{}", std::process::id()))
}

/// Pure helper to resolve the default Downloads directory from explicit OS inputs.
///
/// Returns `None` when `HOME` is unset, empty, or relative (refusing `/tmp` fallback and
/// refusing `/tmp/.config/user-dirs.dirs`).
pub fn default_downloads_dir_from(
    home: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    user_dirs_raw: Option<&str>,
) -> Option<PathBuf> {
    let home = home.filter(|p| !p.as_os_str().is_empty() && p.is_absolute())?;
    let _ = xdg_config_home;
    if let Some(raw) = user_dirs_raw {
        for line in raw.lines() {
            let l = line.trim();
            if let Some(rest) = l.strip_prefix("XDG_DOWNLOAD_DIR=") {
                let unquoted = rest.trim().trim_matches('"');
                let expanded = if let Some(sub) = unquoted.strip_prefix("$HOME/") {
                    home.join(sub)
                } else if unquoted == "$HOME" {
                    home.clone()
                } else {
                    PathBuf::from(unquoted)
                };
                if !expanded.as_os_str().is_empty() && expanded.is_absolute() {
                    return Some(expanded);
                }
            }
        }
    }
    Some(home.join("Downloads"))
}

/// Fallible default Downloads directory detection (returns `None` when OS user home is unset).
pub fn try_default_downloads_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("Downloads"))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())?;
        #[cfg(target_os = "linux")]
        {
            let cfg_root = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| home.join(".config"));
            let user_dirs = std::fs::read_to_string(cfg_root.join("user-dirs.dirs")).ok();
            default_downloads_dir_from(Some(home), Some(cfg_root), user_dirs.as_deref())
        }
        #[cfg(not(target_os = "linux"))]
        {
            default_downloads_dir_from(Some(home), None, None)
        }
    }
}

/// Auto-detect the default Downloads directory per OS:
/// - Linux: read `XDG_DOWNLOAD_DIR` from `~/.config/user-dirs.dirs`, fallback `$HOME/Downloads`.
/// - macOS: `$HOME/Downloads`.
/// - Windows: `%USERPROFILE%\Downloads`.
///
/// If OS user home is unavailable, falls back to a private `0700` directory under
/// [`shell_data_dir()`] (never shared `/tmp/.config/user-dirs.dirs` or `/tmp/Downloads`).
pub fn default_downloads_dir() -> PathBuf {
    try_default_downloads_dir().unwrap_or_else(|| shell_data_dir().join("Downloads"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_downloads_dir_fails_closed_when_home_unset_or_relative() {
        assert_eq!(default_downloads_dir_from(None, None, None), None);
        assert_eq!(
            default_downloads_dir_from(
                None,
                Some(PathBuf::from("/tmp/.config")),
                Some("XDG_DOWNLOAD_DIR=\"/tmp/evil\"")
            ),
            None
        );
        assert_eq!(
            default_downloads_dir_from(Some(PathBuf::from("relative/home")), None, None),
            None
        );
        let home = if cfg!(windows) {
            PathBuf::from(r"C:\Users\alice")
        } else {
            PathBuf::from("/home/alice")
        };
        assert_eq!(
            default_downloads_dir_from(
                Some(home.clone()),
                Some(home.join(".config")),
                Some("XDG_DOWNLOAD_DIR=\"$HOME/MyDownloads\""),
            ),
            Some(home.join("MyDownloads"))
        );
    }

    #[test]
    fn harden_data_dir_rejects_symlink_and_enforces_0700() {
        let base = std::env::temp_dir().join(format!(
            "zaly-paths-harden-{}",
            crate::process::random_hex_128().unwrap()
        ));
        crate::process::harden_data_dir(&base).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&base).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
            let link = base.join("link");
            std::os::unix::fs::symlink(&base, &link).unwrap();
            assert!(crate::process::verify_private_dir(&link).is_err());
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
