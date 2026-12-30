//! Windows Registry autostart (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).

use std::os::windows::process::CommandExt as _;
use std::process::{Command, Stdio};

use zalo_domain::model::settings::ShellSettings;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

fn system_reg_exe() -> std::path::PathBuf {
    let root = std::env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    root.join("System32").join("reg.exe")
}

/// Check whether the user-scope Registry key `HKCU\...\Run\Zaly` currently exists.
fn query_windows_autostart_enabled() -> Option<bool> {
    let status = Command::new(system_reg_exe())
        .creation_flags(CREATE_NO_WINDOW)
        .args(["query", RUN_KEY, "/v", "Zaly"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    Some(status.success())
}

/// Sync autostart on Windows via user-scope Registry (`HKCU\...\Run`, no UAC required).
pub fn sync_autostart(enabled: bool) {
    let mut cmd = Command::new(system_reg_exe());
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if enabled {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let quoted = super::format_windows_autostart_command(&exe.to_string_lossy());
        cmd.args([
            "add", RUN_KEY, "/v", "Zaly", "/t", "REG_SZ", "/d", &quoted, "/f",
        ]);
    } else {
        cmd.args(["delete", RUN_KEY, "/v", "Zaly", "/f"]);
    }
    let _ = cmd.status();
}

pub fn reconcile_autostart(settings: &mut ShellSettings) {
    if let Some(exists) = query_windows_autostart_enabled() {
        if exists {
            // Upgrade legacy Run entries missing `--autostart` or refresh moved `.exe` paths.
            sync_autostart(true);
        }
        if settings.autostart != exists {
            settings.autostart = exists;
        }
    }
}
