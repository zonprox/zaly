//! Install-kind detection, stale update cleanup, and OS-specific atomic swap & relaunch.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use zalo_domain::model::settings::InstallKind;

/// Safe PowerShell extraction command via environment variables (avoids `-Command` string
/// concatenation and escaping issues for paths with spaces or Unicode characters).
pub const WINDOWS_EXPAND_ARCHIVE_CMD: &str = "Expand-Archive -LiteralPath $env:ZALY_UPDATE_ZIP -DestinationPath $env:ZALY_UPDATE_DEST -Force";

/// Returns `true` if `path` resides in a system-managed read-only prefix (`/usr`, `/opt`, `/nix`)
/// or is non-absolute, so self-replacement must be blocked as `InstallKind::SystemPackage`.
pub fn is_system_managed_path(path: &Path) -> bool {
    if !path.is_absolute() {
        return true;
    }
    let check = |p: &Path| {
        p.starts_with("/usr")
            || p.starts_with("/opt")
            || p.starts_with("/nix")
            || p.starts_with("/bin")
            || p.starts_with("/sbin")
    };
    if check(path) {
        return true;
    }
    path.canonicalize().is_ok_and(|c| check(&c))
}

/// Detect the current installation method to choose a safe replacement strategy.
pub fn detect_install_kind() -> InstallKind {
    #[cfg(target_os = "linux")]
    {
        if let Some(appimage) = std::env::var_os("APPIMAGE") {
            let p = PathBuf::from(appimage);
            if !is_system_managed_path(&p) && is_parent_writable(&p) {
                return InstallKind::LinuxAppImage(p);
            }
            return InstallKind::SystemPackage;
        }
    }

    let Ok(exe) = std::env::current_exe() else {
        return InstallKind::SystemPackage;
    };

    #[cfg(target_os = "macos")]
    {
        if let Some(bundle) = find_macos_app_bundle(&exe) {
            if is_parent_writable(&bundle) {
                return InstallKind::MacAppBundle(bundle);
            }
            return InstallKind::SystemPackage;
        }
    }

    #[cfg(target_os = "linux")]
    {
        if is_system_managed_path(&exe) {
            return InstallKind::SystemPackage;
        }
    }

    if is_parent_writable(&exe) {
        InstallKind::PortableBinary(exe)
    } else {
        InstallKind::SystemPackage
    }
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn find_macos_app_bundle(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    if app_dir.extension()?.to_str()? == "app" {
        Some(app_dir.to_path_buf())
    } else {
        None
    }
}

fn is_parent_writable(target: &Path) -> bool {
    let Some(parent) = target.parent() else {
        return false;
    };
    let nonce =
        crate::process::random_hex_128().unwrap_or_else(|_| format!("pid-{}", std::process::id()));
    let probe = parent.join(format!(".zaly-write-probe-{nonce}"));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub(crate) fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Clean up leftover `.old` / temporary files from a previous self-update (especially on Windows)
/// and prune staged update files older than 24 hours.
pub fn cleanup_stale_update_files(updates_dir: &Path) {
    if let Ok(exe) = std::env::current_exe() {
        let old = append_suffix(&exe, ".old");
        if old.exists() {
            let _ = fs::remove_file(&old);
        }
        let tmp = append_suffix(&exe, ".zaly-update.tmp");
        if tmp.exists() {
            let _ = fs::remove_file(&tmp);
        }
    }
    if let Ok(entries) = fs::read_dir(updates_dir) {
        let cutoff = std::time::SystemTime::now()
            .checked_sub(Duration::from_secs(24 * 3600))
            .unwrap_or(std::time::UNIX_EPOCH);
        for entry in entries.flatten() {
            if let Ok(meta) = entry.metadata()
                && let Ok(modified) = meta.modified()
                && modified < cutoff
            {
                let p = entry.path();
                if p.is_dir() {
                    let _ = fs::remove_dir_all(&p);
                } else {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
}

/// Apply the verified update package and restart Zaly (OS-specific atomic swap).
pub fn apply_and_relaunch(
    kind: &InstallKind,
    staged_path: &Path,
    updates_dir: &Path,
) -> Result<(), String> {
    let md = fs::symlink_metadata(staged_path)
        .map_err(|_| "Staged update file not found".to_string())?;
    if md.file_type().is_symlink() || !md.is_file() {
        return Err("Staged update path must be a regular file".into());
    }
    match kind {
        InstallKind::SystemPackage => Err(
            "System package installations must be updated through the OS package manager or GitHub Releases"
                .into(),
        ),
        InstallKind::LinuxAppImage(target) | InstallKind::PortableBinary(target) => {
            #[cfg(target_os = "linux")]
            if is_system_managed_path(target) {
                return Err(
                    "Refusing self-update on system-managed installation path".into(),
                );
            }
            apply_binary_swap_and_relaunch(target, staged_path, updates_dir)
        }
        InstallKind::MacAppBundle(bundle_path) => {
            apply_macos_bundle_swap_and_relaunch(bundle_path, staged_path, updates_dir)
        }
    }
}

fn apply_binary_swap_and_relaunch(
    target: &Path,
    staged_path: &Path,
    updates_dir: &Path,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        windows::apply_binary_swap_and_relaunch(target, staged_path, updates_dir)
    }
    #[cfg(target_os = "linux")]
    {
        let _ = updates_dir;
        linux::apply_binary_swap_and_relaunch(target, staged_path)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        let _ = updates_dir;
        apply_posix_binary_swap_and_relaunch(target, staged_path)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn apply_posix_binary_swap_and_relaunch(target: &Path, staged_path: &Path) -> Result<(), String> {
    let _ = target
        .parent()
        .ok_or_else(|| "Cannot determine current installation directory".to_string())?;
    let incoming = append_suffix(target, ".zaly-update.tmp");
    let _ = fs::remove_file(&incoming);
    fs::copy(staged_path, &incoming).map_err(|e| format!("Failed to stage update binary: {e}"))?;
    set_executable(&incoming)?;
    fs::rename(&incoming, target).map_err(|e| format!("Failed to replace executable: {e}"))?;
    let _ = fs::remove_file(staged_path);
    std::process::Command::new(target)
        .spawn()
        .map_err(|e| format!("Updated binary, but failed to relaunch application: {e}"))?;
    Ok(())
}

fn apply_macos_bundle_swap_and_relaunch(
    bundle_path: &Path,
    staged_path: &Path,
    updates_dir: &Path,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        macos::apply_macos_bundle_swap_and_relaunch(bundle_path, staged_path, updates_dir)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (bundle_path, staged_path, updates_dir);
        Err("macOS bundle updates are only supported on macOS".into())
    }
}

#[cfg(unix)]
pub(crate) fn set_executable(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)
        .map_err(|e| format!("Failed to read file permissions: {e}"))?
        .permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)
        .map_err(|e| format!("Failed to set executable permissions: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_expand_command_uses_env_vars_not_broken_powershell_args() {
        assert!(WINDOWS_EXPAND_ARCHIVE_CMD.contains("$env:ZALY_UPDATE_ZIP"));
        assert!(WINDOWS_EXPAND_ARCHIVE_CMD.contains("$env:ZALY_UPDATE_DEST"));
        assert!(!WINDOWS_EXPAND_ARCHIVE_CMD.contains("$args"));
    }

    #[test]
    fn find_macos_bundle_resolves_app_root() {
        let p = Path::new("/Applications/Zaly.app/Contents/MacOS/zaly");
        assert_eq!(
            find_macos_app_bundle(p),
            Some(PathBuf::from("/Applications/Zaly.app"))
        );
        assert_eq!(find_macos_app_bundle(Path::new("/usr/bin/zaly")), None);
    }

    #[test]
    fn system_managed_paths_block_appimage_self_update() {
        assert!(is_system_managed_path(Path::new("/usr/bin/Zaly.AppImage")));
        assert!(is_system_managed_path(Path::new("/opt/zaly/Zaly.AppImage")));
        assert!(is_system_managed_path(Path::new(
            "/nix/store/abc-zaly/bin/zaly"
        )));
        assert!(is_system_managed_path(Path::new("relative/Zaly.AppImage")));
        let user_path = if cfg!(windows) {
            Path::new(r"C:\Users\alice\Applications\Zaly.AppImage")
        } else {
            Path::new("/home/alice/Applications/Zaly.AppImage")
        };
        assert!(!is_system_managed_path(user_path));
    }
}
