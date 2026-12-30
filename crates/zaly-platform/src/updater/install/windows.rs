//! Windows portable executable extraction, `.old` backup swap, and relaunch.

use std::fs;
use std::os::windows::process::CommandExt as _;
use std::path::Path;

use super::{WINDOWS_EXPAND_ARCHIVE_CMD, append_suffix};

pub fn apply_binary_swap_and_relaunch(
    target: &Path,
    staged_path: &Path,
    updates_dir: &Path,
) -> Result<(), String> {
    let _ = target
        .parent()
        .ok_or_else(|| "Cannot determine current installation directory".to_string())?;
    let incoming = append_suffix(target, ".zaly-update.tmp");
    let _ = fs::remove_file(&incoming);

    if staged_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
    {
        extract_windows_exe_from_zip(staged_path, updates_dir, &incoming)?;
    } else {
        fs::copy(staged_path, &incoming)
            .map_err(|e| format!("Failed to stage update binary: {e}"))?;
    }

    let backup = append_suffix(target, ".old");
    let _ = fs::remove_file(&backup);
    fs::rename(target, &backup)
        .map_err(|e| format!("Failed to back up existing Windows executable: {e}"))?;
    if let Err(err) = fs::rename(&incoming, target) {
        let _ = fs::rename(&backup, target);
        return Err(format!("Failed to replace executable: {err}"));
    }

    let _ = fs::remove_file(staged_path);

    std::process::Command::new(target)
        .spawn()
        .map_err(|e| format!("Update applied, but failed to relaunch application: {e}"))?;

    Ok(())
}

fn extract_windows_exe_from_zip(
    zip_path: &Path,
    updates_dir: &Path,
    out_exe: &Path,
) -> Result<(), String> {
    let extract_dir = updates_dir.join("win-extract");
    let _ = fs::remove_dir_all(&extract_dir);
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Failed to create extraction directory: {e}"))?;

    let system_root = std::env::var_os("SystemRoot")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    let ps_exe = system_root
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let mut cmd = std::process::Command::new(ps_exe);
    cmd.creation_flags(0x0800_0000);
    let status = cmd
        .env("ZALY_UPDATE_ZIP", zip_path)
        .env("ZALY_UPDATE_DEST", &extract_dir)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            WINDOWS_EXPAND_ARCHIVE_CMD,
        ])
        .status()
        .map_err(|e| format!("Failed to launch PowerShell archive extractor: {e}"))?;
    if !status.success() {
        return Err("Windows update archive extraction failed".into());
    }

    let candidate = extract_dir.join("zaly.exe");
    let found = if candidate.exists() {
        Some(candidate)
    } else {
        fs::read_dir(&extract_dir).ok().and_then(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .find(|p| p.extension().and_then(|x| x.to_str()) == Some("exe"))
        })
    };
    let Some(exe) = found else {
        return Err("zaly.exe not found inside Windows update archive".into());
    };
    fs::copy(&exe, out_exe).map_err(|e| format!("Failed to copy extracted executable: {e}"))?;
    let _ = fs::remove_dir_all(&extract_dir);
    Ok(())
}
