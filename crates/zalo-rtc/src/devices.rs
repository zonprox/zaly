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

fn platform_default_camera() -> String {
    #[cfg(target_os = "windows")]
    {
        "video=Integrated Camera".to_string()
    }
    #[cfg(target_os = "macos")]
    {
        "0:none".to_string()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        "/dev/video0".to_string()
    }
}

pub(crate) fn resolve_camera_device_from_list<F>(
    saved: &str,
    override_cam: Option<&str>,
    available: &[VideoDeviceInfo],
    fallback_fn: F,
) -> String
where
    F: FnOnce() -> String,
{
    if let Some(cam) = override_cam.map(str::trim).filter(|s| !s.is_empty()) {
        return cam.to_string();
    }
    let saved = saved.trim();
    if !saved.is_empty() {
        if let Some(matched) = available
            .iter()
            .find(|d| d.path == saved || d.label == saved)
        {
            return matched.path.clone();
        }
        #[cfg(target_os = "linux")]
        if saved.starts_with("/dev/") && Path::new(saved).exists() {
            return saved.to_string();
        }
    }
    if let Some(color) = available.iter().find(|d| !d.is_ir) {
        return color.path.clone();
    }
    if let Some(first) = available.first() {
        return first.path.clone();
    }
    fallback_fn()
}

/// Resolve the preferred camera device using `ZaloCoreConfig` (`ZALY_CAMERA`), saved preference,
/// and physical camera discovery (preferring color cameras over IR sensors).
///
/// Cross-platform: validates saved device IDs against `list_video_devices()` on Linux, Windows
/// (`video=...`), and macOS (`0:none`), falling back for capture when temporarily unplugged
/// without overwriting `zcall-devices.json`.
pub fn preferred_camera_device_with_config(data_dir: &Path, cfg: &ZaloCoreConfig) -> String {
    if let Some(cam) = config::preferred_camera_override(cfg) {
        return cam.to_string();
    }
    let prefs = load_device_prefs(data_dir);
    let available = list_video_devices();
    resolve_camera_device_from_list(&prefs.camera, None, &available, platform_default_camera)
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

    #[test]
    fn saved_camera_device_works_across_platforms_and_preserves_unplugged_pref() {
        let dir = std::env::temp_dir().join(format!("zalo-rtc-unplugged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        // Windows DirectShow name is NOT a filesystem path, yet must resolve when present.
        let win_saved = "video=USB Pro Webcam";
        save_camera_device_pref(&dir, win_saved);
        let win_available = vec![
            VideoDeviceInfo {
                path: "video=Integrated Camera".into(),
                label: "Integrated Camera".into(),
                is_ir: false,
            },
            VideoDeviceInfo {
                path: "video=USB Pro Webcam".into(),
                label: "USB Pro Webcam".into(),
                is_ir: false,
            },
        ];
        assert_eq!(
            resolve_camera_device_from_list(
                &saved_camera_device_pref(&dir),
                None,
                &win_available,
                || { "fallback".into() }
            ),
            "video=USB Pro Webcam"
        );

        // macOS AVFoundation index ("1:none") must resolve when present.
        let mac_available = vec![
            VideoDeviceInfo {
                path: "0:none".into(),
                label: "FaceTime HD Camera".into(),
                is_ir: false,
            },
            VideoDeviceInfo {
                path: "1:none".into(),
                label: "Continuity Camera".into(),
                is_ir: false,
            },
        ];
        assert_eq!(
            resolve_camera_device_from_list("1:none", None, &mac_available, || "fallback".into()),
            "1:none"
        );

        // When saved USB camera is temporarily unplugged, capture falls back to available color
        // camera WITHOUT overwriting `zcall-devices.json`.
        let unplugged_available = vec![
            VideoDeviceInfo {
                path: "video=Windows Hello IR".into(),
                label: "Windows Hello IR".into(),
                is_ir: true,
            },
            VideoDeviceInfo {
                path: "video=Integrated Camera".into(),
                label: "Integrated Camera".into(),
                is_ir: false,
            },
        ];
        let captured = resolve_camera_device_from_list(
            &saved_camera_device_pref(&dir),
            None,
            &unplugged_available,
            || "fallback".into(),
        );
        assert_eq!(captured, "video=Integrated Camera");
        // Saved preference on disk MUST remain intact!
        assert_eq!(saved_camera_device_pref(&dir), win_saved);

        // Also test `preferred_camera_device_with_config` with an unplugged path does not mutate disk.
        save_camera_device_pref(&dir, "/dev/video99_unplugged");
        save_audio_device_pref(
            &dir,
            Some("usb-mic-disconnected"),
            Some("usb-spk-disconnected"),
        );
        let _ = preferred_camera_device_with_config(&dir, &ZaloCoreConfig::default());
        assert_eq!(saved_camera_device_pref(&dir), "/dev/video99_unplugged");
        assert_eq!(
            saved_audio_device_prefs(&dir),
            (
                "usb-mic-disconnected".to_string(),
                "usb-spk-disconnected".to_string()
            )
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
