//! Audio/video device selection and persistence (`zcall-devices.json`).

use std::path::Path;

use zalo_domain::config::ZaloCoreConfig;
use zalo_domain::model::call::{AudioDeviceLists, DevicePrefs, VideoDeviceInfo};
use zalo_domain::paths::call_device_prefs_path;

use crate::config;

pub fn load_device_prefs(data_dir: &Path) -> DevicePrefs {
    let Ok(raw) = std::fs::read_to_string(call_device_prefs_path(data_dir)) else {
        return DevicePrefs::default();
    };
    serde_json::from_str::<DevicePrefs>(&raw).unwrap_or_default()
}

fn write_device_prefs(data_dir: &Path, prefs: &DevicePrefs) {
    let path = call_device_prefs_path(data_dir);
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(s) = serde_json::to_string_pretty(prefs) {
        let _ = std::fs::write(path, s);
    }
}

pub fn save_camera_device_pref(data_dir: &Path, camera: &str) {
    let mut prefs = load_device_prefs(data_dir);
    prefs.camera = camera.trim().to_string();
    write_device_prefs(data_dir, &prefs);
}

pub fn save_audio_device_pref(data_dir: &Path, input: Option<&str>, output: Option<&str>) {
    let mut prefs = load_device_prefs(data_dir);
    if let Some(i) = input {
        prefs.mic = i.trim().to_string();
    }
    if let Some(o) = output {
        prefs.speaker = o.trim().to_string();
    }
    write_device_prefs(data_dir, &prefs);
}

pub fn saved_audio_device_prefs(data_dir: &Path) -> (String, String) {
    let prefs = load_device_prefs(data_dir);
    (prefs.mic, prefs.speaker)
}

pub fn saved_camera_device_pref(data_dir: &Path) -> String {
    load_device_prefs(data_dir).camera
}

/// Resolve the preferred camera device using `ZaloCoreConfig` (`ZALY_CAMERA`), saved preference,
/// and physical camera discovery (preferring color cameras over IR sensors).
pub fn preferred_camera_device_with_config(data_dir: &Path, cfg: &ZaloCoreConfig) -> String {
    if let Some(cam) = config::preferred_camera_override(cfg) {
        return cam.to_string();
    }
    let prefs = load_device_prefs(data_dir);
    let saved = prefs.camera.trim();
    if !saved.is_empty() && Path::new(saved).exists() {
        return saved.to_string();
    }
    zalo_media::video::preferred_camera_device(None)
}

pub fn preferred_camera_device(data_dir: &Path) -> String {
    preferred_camera_device_with_config(data_dir, &config::core_config())
}

#[cfg(target_os = "linux")]
fn pactl_default_device(arg: &str) -> Option<String> {
    let out = std::process::Command::new("pactl").arg(arg).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let low = name.to_ascii_lowercase();
    if name.is_empty()
        || low.contains(".monitor")
        || low.contains("echo-cancel")
        || low.contains("null")
        || low.contains("dummy")
    {
        None
    } else {
        Some(name)
    }
}

#[cfg(not(target_os = "linux"))]
fn pactl_default_device(_arg: &str) -> Option<String> {
    None
}

/// System default `(mic, speaker)` pair (preferring `pactl` on Linux, falling back to `"default"`).
pub fn system_default_audio_devices() -> (String, String) {
    let mic = pactl_default_device("get-default-source").unwrap_or_else(|| "default".to_string());
    let spk = pactl_default_device("get-default-sink").unwrap_or_else(|| "default".to_string());
    (mic, spk)
}

/// Preferred `(mic, speaker)` pair from `zcall-devices.json` or system defaults.
pub fn preferred_audio_devices(data_dir: &Path) -> (String, String) {
    let prefs = load_device_prefs(data_dir);
    let (sys_mic, sys_spk) = system_default_audio_devices();
    let mic = if !prefs.mic.trim().is_empty() && prefs.mic.trim() != "default" {
        prefs.mic.trim().to_string()
    } else {
        sys_mic
    };
    let spk = if !prefs.speaker.trim().is_empty() && prefs.speaker.trim() != "default" {
        prefs.speaker.trim().to_string()
    } else {
        sys_spk
    };
    (mic, spk)
}

/// Enumerate physical audio `(inputs, outputs)` as `(id, label)` pairs.
pub fn list_audio_devices() -> AudioDeviceLists {
    zalo_media::audio::list_audio_device_pairs()
}

/// Enumerate physical cameras (color cameras first, IR sensors last).
pub fn list_video_devices() -> Vec<VideoDeviceInfo> {
    zalo_media::video::list_video_devices()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn device_prefs_roundtrip_and_camera_override() {
        let dir = std::env::temp_dir().join(format!("zalo-rtc-dev-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        save_audio_device_pref(&dir, Some("  mic-1 "), Some(" spk-2 "));
        save_camera_device_pref(&dir, " /dev/video2 ");
        assert_eq!(
            saved_audio_device_prefs(&dir),
            ("mic-1".to_string(), "spk-2".to_string())
        );
        assert_eq!(saved_camera_device_pref(&dir), "/dev/video2");

        let mut map = BTreeMap::new();
        map.insert("ZALY_CAMERA".into(), "/dev/video9".into());
        let cfg = ZaloCoreConfig::from_map(&map);
        assert_eq!(
            preferred_camera_device_with_config(&dir, &cfg),
            "/dev/video9"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
