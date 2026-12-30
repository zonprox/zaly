//! macOS AVFoundation camera and screen input discovery.

use zalo_domain::model::call::VideoDeviceInfo;

use super::is_ir_camera_label;

/// Probe `"Capture screen 0"` index in `ffmpeg -f avfoundation -list_devices true` output.
pub fn parse_avfoundation_screen_index(stderr_text: &str) -> Option<String> {
    let mut in_video = false;
    for line in stderr_text.lines() {
        if line.contains("AVFoundation video devices") {
            in_video = true;
            continue;
        }
        if line.contains("AVFoundation audio devices") {
            break;
        }
        if !in_video {
            continue;
        }
        if line.to_ascii_lowercase().contains("capture screen")
            && let Some(after) = line.split("] [").nth(1)
            && let Some((num, _)) = after.split_once(']')
        {
            let trimmed = num.trim();
            if !trimmed.is_empty() && trimmed.chars().all(|c| c.is_ascii_digit()) {
                return Some(format!("{trimmed}:none"));
            }
        }
    }
    None
}

/// Parse camera list from `ffmpeg -f avfoundation -list_devices true -i ""` output (macOS).
pub fn parse_avfoundation_video_devices(stderr_text: &str) -> Vec<VideoDeviceInfo> {
    let mut list = Vec::new();
    let mut in_video = false;
    for line in stderr_text.lines() {
        if line.contains("AVFoundation video devices") {
            in_video = true;
            continue;
        }
        if line.contains("AVFoundation audio devices") {
            break;
        }
        if !in_video {
            continue;
        }
        if let Some(after) = line.split("] [").nth(1)
            && let Some((idx_raw, name_raw)) = after.split_once(']')
        {
            let idx = idx_raw.trim();
            let name = name_raw.trim();
            if idx.is_empty()
                || !idx.chars().all(|c| c.is_ascii_digit())
                || name.is_empty()
                || name.to_ascii_lowercase().contains("capture screen")
            {
                continue;
            }
            let is_ir = is_ir_camera_label(name);
            list.push(VideoDeviceInfo {
                path: format!("{idx}:none"),
                label: name.to_string(),
                is_ir,
            });
        }
    }
    list.sort_by_key(|d| d.is_ir);
    list
}

#[cfg(target_os = "macos")]
pub(crate) fn detect_macos_avfoundation_screen_input() -> String {
    use std::process::{Command, Stdio};
    if let Ok(out) = Command::new(crate::video::capture::ffmpeg_executable())
        .args([
            "-hide_banner",
            "-f",
            "avfoundation",
            "-list_devices",
            "true",
            "-i",
            "",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
    {
        let text = String::from_utf8_lossy(&out.stderr);
        if let Some(found) = parse_avfoundation_screen_index(&text) {
            return found;
        }
    }
    "1:none".to_string()
}

#[cfg(target_os = "macos")]
pub(crate) fn list_macos_video_devices() -> Vec<VideoDeviceInfo> {
    use std::process::{Command, Stdio};
    if let Ok(out) = Command::new(crate::video::capture::ffmpeg_executable())
        .args([
            "-hide_banner",
            "-f",
            "avfoundation",
            "-list_devices",
            "true",
            "-i",
            "",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
    {
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return parse_avfoundation_video_devices(&text);
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avfoundation_screen_index_parser_finds_capture_screen() {
        let sample = "\
[AVFoundation indev @ 0x1] AVFoundation video devices:\n\
[AVFoundation indev @ 0x1] [0] FaceTime HD Camera\n\
[AVFoundation indev @ 0x1] [1] Capture screen 0\n\
[AVFoundation indev @ 0x1] AVFoundation audio devices:\n\
[AVFoundation indev @ 0x1] [0] MacBook Pro Microphone\n";
        assert_eq!(
            parse_avfoundation_screen_index(sample).as_deref(),
            Some("1:none")
        );
    }

    #[test]
    fn avfoundation_video_devices_skips_screen_and_demotes_ir() {
        let sample = "\
[AVFoundation indev @ 0x1] AVFoundation video devices:\n\
[AVFoundation indev @ 0x1] [0] Integrated IR Camera\n\
[AVFoundation indev @ 0x1] [1] FaceTime HD Camera\n\
[AVFoundation indev @ 0x1] [2] Capture screen 0\n\
[AVFoundation indev @ 0x1] AVFoundation audio devices:\n";
        let devs = parse_avfoundation_video_devices(sample);
        assert_eq!(devs.len(), 2);
        assert_eq!(devs[0].label, "FaceTime HD Camera");
        assert!(!devs[0].is_ir);
        assert_eq!(devs[1].label, "Integrated IR Camera");
        assert!(devs[1].is_ir);
    }
}
