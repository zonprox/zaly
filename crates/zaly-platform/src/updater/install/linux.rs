//! Linux AppImage / portable binary atomic swap and relaunch.

use std::fs;
use std::path::Path;

use super::{append_suffix, set_executable};

pub fn apply_binary_swap_and_relaunch(target: &Path, staged_path: &Path) -> Result<(), String> {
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
        .map_err(|e| format!("Update applied, but failed to relaunch application: {e}"))?;

    Ok(())
}
