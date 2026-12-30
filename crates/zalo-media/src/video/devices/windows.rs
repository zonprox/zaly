//! Windows DirectShow camera enumeration.

use zalo_domain::model::call::VideoDeviceInfo;

use super::is_ir_camera_label;

/// Parse camera list from `ffmpeg -list_devices true -f dshow -i dummy` output (Windows).
pub fn parse_dshow_video_devices(stderr_text: &str) -> Vec<VideoDeviceInfo> {
    let mut list = Vec::new();
    let mut in_video_section = true;
    for line in stderr_text.lines() {
        let low = line.to_ascii_lowercase();
        if low.contains("directshow audio devices") {
            in_video_section = false;
            continue;
        }
        if low.contains("directshow video devices") {
            in_video_section = true;
            continue;
        }
        if low.contains("alternative name") || line.contains("(audio)") {
            continue;
        }
        if !in_video_section && !line.contains("(video)") {
            continue;
        }
        if let Some(first_q) = line.find('"') {
            let rest = &line[first_q + 1..];
            if let Some(end_q) = rest.find('"') {
                let raw_name = rest[..end_q].trim();
                if !raw_name.is_empty() {
                    let is_ir = is_ir_camera_label(raw_name);
                    list.push(VideoDeviceInfo {
                        path: format!("video={raw_name}"),
                        label: raw_name.to_string(),
                        is_ir,
                    });
                }
            }
        }
    }
    list.sort_by_key(|d| d.is_ir);
    list
}

#[cfg(target_os = "windows")]
pub(crate) fn list_windows_video_devices() -> Vec<VideoDeviceInfo> {
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};

    let mut cmd = Command::new(crate::video::capture::ffmpeg_executable());
    cmd.creation_flags(0x0800_0000)
        .args([
            "-hide_banner",
            "-list_devices",
            "true",
            "-f",
            "dshow",
            "-i",
            "dummy",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Ok(out) = cmd.output() {
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return parse_dshow_video_devices(&text);
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dshow_video_devices_demotes_ir() {
        let sample = "\
[dshow @ 0x1] DirectShow video devices (some may be both video and audio devices)\n\
[dshow @ 0x1]  \"Windows Hello IR Camera\" (video)\n\
[dshow @ 0x1]     Alternative name \"@device_pnp_ir\"\n\
[dshow @ 0x1]  \"HD Pro Webcam C920\" (video)\n\
[dshow @ 0x1] DirectShow audio devices\n\
[dshow @ 0x1]  \"Microphone\" (audio)\n";
        let devs = parse_dshow_video_devices(sample);
        assert_eq!(devs.len(), 2);
        assert_eq!(devs[0].path, "video=HD Pro Webcam C920");
        assert!(!devs[0].is_ir);
        assert_eq!(devs[1].path, "video=Windows Hello IR Camera");
        assert!(devs[1].is_ir);
    }
}
