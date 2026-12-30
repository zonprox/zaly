//! Filesystem permission hardening (`0700` dirs / `0600` files) and legacy file cleanup.

use std::path::Path;

/// Tighten single-file permissions to `0600` on Unix (no-op on Windows due to per-user NTFS ACLs).
pub fn set_file_mode_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(md) = std::fs::metadata(path)
            && md.is_file()
        {
            let mut p = md.permissions();
            if p.mode() & 0o777 != 0o600 {
                p.set_mode(0o600);
                let _ = std::fs::set_permissions(path, p);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Tighten directory permissions to `0700` on Unix.
pub fn set_dir_mode_0700(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(md) = std::fs::metadata(path)
            && md.is_dir()
        {
            let mut p = md.permissions();
            if p.mode() & 0o777 != 0o700 {
                p.set_mode(0o700);
                let _ = std::fs::set_permissions(path, p);
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Tighten permissions on the root data directory, subdirectories, and log files, and delete
/// leftover plaintext cookie files from legacy versions if present on disk.
pub fn harden_data_dir(data_dir: &Path) {
    set_dir_mode_0700(data_dir);
    for sub in ["accounts", "thumbs", "rich-cache", "downloads"] {
        set_dir_mode_0700(&data_dir.join(sub));
    }
    for fname in [
        "session.json",
        "app.log",
        "app.log.old",
        "call.log",
        "call.log.1",
        "group.log",
        "sync.log",
        "zaly.db",
        "zaly.db-wal",
        "zaly.db-shm",
    ] {
        set_file_mode_0600(&data_dir.join(fname));
    }
    // Delete leftover plaintext cookie files from legacy installations if still present on disk.
    let legacy_cookies = data_dir.join("webview-session-cookies.txt");
    if legacy_cookies.exists() {
        let _ = std::fs::remove_file(&legacy_cookies);
    }
    // Tighten permissions on each `accounts/<uid>` directory + `sync.log` + `zaly.db*`.
    if let Ok(entries) = std::fs::read_dir(data_dir.join("accounts")) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                set_dir_mode_0700(&p);
                for sub in ["files", "thumbs"] {
                    set_dir_mode_0700(&p.join(sub));
                }
                for f in ["sync.log", "zaly.db", "zaly.db-wal", "zaly.db-shm"] {
                    set_file_mode_0600(&p.join(f));
                }
            }
        }
    }
}
