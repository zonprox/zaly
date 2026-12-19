//! Linux V4L2 camera enumeration and IR sensor probing.

use std::process::{Command, Stdio};

use zalo_domain::model::call::VideoDeviceInfo;

use super::is_ir_camera_label;
use crate::video::capture::ffmpeg_executable;

/// Inspect V4L2 pixel formats of `/dev/videoN` via `ffmpeg -list_formats`:
/// - `Some(true)`: outputs only grayscale/monochrome (`gray`/`grey`/`y16`/`y8`), no color -> IR camera.
/// - `Some(false)`: has color formats (`yuyv`/`nv12`/`rgb`/`bgr`/`uyvy`/`mjpeg` without `gray`).
/// - `None`: failed to open or indeterminate (e.g. metadata node).
fn probe_v4l2_is_ir(dev_path: &str) -> Option<bool> {
    let out = Command::new(ffmpeg_executable())
        .args([
            "-hide_banner",
            "-f",
            "v4l2",
            "-list_formats",
            "all",
            "-i",
            dev_path,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .ok()?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .to_ascii_lowercase();
    let has_raw_gray = text.contains("8-bit greyscale")
        || text.contains("16-bit greyscale")
        || text.contains(": gray ")
        || text.contains(" gray :")
        || text.contains(" y16 ")
        || text.contains(" grey ");
    let has_raw_color = text.contains("yuyv")
        || text.contains("nv12")
        || text.contains("uyvy")
        || text.contains("rgb24")
        || text.contains("bgr24")
        || text.contains("yu12");
    let has_mjpeg = text.contains("mjpeg") || text.contains("motion-jpeg");
    if !has_raw_gray && !has_raw_color && !has_mjpeg {
        return None;
    }
    Some(has_raw_gray && !has_raw_color)
}

/// Enumerate physical V4L2 cameras from `/sys/class/video4linux/video*`
/// (skipping metadata nodes with `index != 0` and sorting color cameras before IR sensors).
pub(crate) fn list_linux_video_devices() -> Vec<VideoDeviceInfo> {
    let Ok(entries) = std::fs::read_dir("/sys/class/video4linux") else {
        return Vec::new();
    };
    let mut nodes: Vec<(u32, String, String)> = Vec::new();
    for ent in entries.flatten() {
        let fname = ent.file_name().to_string_lossy().to_string();
        let Some(num_str) = fname.strip_prefix("video") else {
            continue;
        };
        let Ok(num) = num_str.parse::<u32>() else {
            continue;
        };
        let base = ent.path();
        // Skip metadata nodes (index > 0 in V4L2 pairs video0/video1, video2/video3...).
        let idx = std::fs::read_to_string(base.join("index"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        if idx != 0 {
            continue;
        }
        let name = std::fs::read_to_string(base.join("name"))
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|_| fname.clone());
        nodes.push((num, format!("/dev/{fname}"), name));
    }
    nodes.sort_by_key(|(n, _, _)| *n);

    let mut list = Vec::new();
    for (_, path, raw_name) in nodes {
        // Read full USB interface name from sysfs (avoids 32-byte truncation and does NOT open
        // the device, preventing IR LEDs/sensors from triggering during enumeration).
        let dev_fname = path.strip_prefix("/dev/").unwrap_or("");
        let iface = std::fs::read_to_string(format!(
            "/sys/class/video4linux/{dev_fname}/device/interface"
        ))
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
        let label_is_ir = is_ir_camera_label(&raw_name) || is_ir_camera_label(&iface);
        let is_ir = if label_is_ir {
            true
        } else {
            probe_v4l2_is_ir(&path) == Some(true)
        };
        let base_label = if !iface.is_empty() && iface.len() > raw_name.len() {
            iface
        } else {
            raw_name
        };
        let label = if is_ir && !base_label.to_ascii_lowercase().contains("ir") {
            format!("{base_label} (IR)")
        } else {
            base_label
        };
        list.push(VideoDeviceInfo { path, label, is_ir });
    }
    list.sort_by_key(|d| d.is_ir);
    list
}
