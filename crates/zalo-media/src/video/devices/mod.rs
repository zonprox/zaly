//! Cross-platform camera device enumeration and IR sensor filtering.

#[cfg(target_os = "linux")]
pub mod linux;
pub mod macos;
pub mod windows;

use zalo_domain::model::call::VideoDeviceInfo;
use zalo_domain::ports::media::VideoDevicePort;

/// Detect infrared cameras (IR / Windows Hello / Depth / monochrome sensors).
pub fn is_ir_camera_label(label: &str) -> bool {
    let low = label.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    if low.contains("infra-red")
        || low.contains("infrared")
        || low.contains("windows hello")
        || low.contains("depth")
        || low.contains("ir camera")
        || low.contains("camera ir")
        || low.contains("ir webcam")
        || low.contains("grey")
        || low.contains("gray")
    {
        return true;
    }
    if low
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "ir")
    {
        return true;
    }
    // Linux UVC driver often truncates names to 32 bytes: "USB2.0 FHD UVC WebCam: USB2.0 IR" -> "...: USB2.0 I"
    if low.ends_with(" i") && low.contains("webcam") {
        return true;
    }
    false
}

/// Enumerate physical cameras per OS, placing color cameras before infrared (IR) sensors.
pub fn list_video_devices() -> Vec<VideoDeviceInfo> {
    #[cfg(target_os = "linux")]
    {
        linux::list_linux_video_devices()
    }
    #[cfg(target_os = "windows")]
    {
        windows::list_windows_video_devices()
    }
    #[cfg(target_os = "macos")]
    {
        macos::list_macos_video_devices()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Vec::new()
    }
}

/// Select the preferred camera device: explicit override first, then first non-IR camera,
/// then first detected camera, then platform default fallback.
pub fn preferred_camera_device(override_env: Option<&str>) -> String {
    if let Some(cam) = override_env.map(str::trim).filter(|s| !s.is_empty()) {
        return cam.to_string();
    }
    let devs = list_video_devices();
    if let Some(color) = devs.iter().find(|d| !d.is_ir) {
        return color.path.clone();
    }
    if let Some(first) = devs.first() {
        return first.path.clone();
    }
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

/// `zalo_domain::ports::media::VideoDevicePort` implementation backed by `zalo-media`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ZaloVideoDevicePort;

impl VideoDevicePort for ZaloVideoDevicePort {
    fn list_video_devices(&self) -> Vec<VideoDeviceInfo> {
        list_video_devices()
    }

    fn preferred_camera_device(&self, override_env: Option<&str>) -> String {
        preferred_camera_device(override_env)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ir_camera_label_detection() {
        assert!(is_ir_camera_label("Integrated IR Camera"));
        assert!(is_ir_camera_label("Windows Hello Face"));
        assert!(is_ir_camera_label("USB2.0 FHD UVC WebCam: USB2.0 I"));
        assert!(!is_ir_camera_label("HD Pro Webcam C920"));
        assert!(!is_ir_camera_label("FaceTime HD Camera"));
    }

    #[test]
    fn preferred_camera_respects_override() {
        assert_eq!(
            preferred_camera_device(Some("  /dev/video2  ")),
            "/dev/video2"
        );
    }
}
