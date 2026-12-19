//! macOS `.app` bundle atomic swap and `open -n` relaunch.

use std::fs;
use std::path::Path;

use super::append_suffix;

pub fn apply_macos_bundle_swap_and_relaunch(
    bundle_path: &Path,
    staged_path: &Path,
    updates_dir: &Path,
) -> Result<(), String> {
    let extract_dir = updates_dir.join("mac-extract");
    let _ = fs::remove_dir_all(&extract_dir);
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Failed to create extraction directory: {e}"))?;

    let status = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(staged_path)
        .arg("-C")
        .arg(&extract_dir)
        .status()
        .map_err(|e| format!("Failed to extract macOS update archive: {e}"))?;
    if !status.success() {
        return Err("macOS update archive extraction failed".into());
    }

    let new_bundle = fs::read_dir(&extract_dir)
        .ok()
        .and_then(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .find(|p| p.extension().and_then(|x| x.to_str()) == Some("app"))
        })
        .ok_or_else(|| "Zaly.app not found inside update archive".to_string())?;

    let backup = append_suffix(bundle_path, ".old");
    let _ = fs::remove_dir_all(&backup);
    fs::rename(bundle_path, &backup)
        .map_err(|e| format!("Failed to back up existing Zaly.app bundle: {e}"))?;
    if let Err(err) = fs::rename(&new_bundle, bundle_path) {
        let _ = fs::rename(&backup, bundle_path);
        return Err(format!("Failed to install new Zaly.app bundle: {err}"));
    }
    let _ = fs::remove_dir_all(&backup);
    let _ = fs::remove_dir_all(&extract_dir);
    let _ = fs::remove_file(staged_path);

    std::process::Command::new("open")
        .arg("-n")
        .arg(bundle_path)
        .spawn()
        .map_err(|e| format!("Update applied, but failed to relaunch Zaly.app: {e}"))?;

    Ok(())
}
