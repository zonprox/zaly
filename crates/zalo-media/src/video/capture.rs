//! Camera and screen capture into H.264 Annex-B NAL units via `ffmpeg` / `gst-launch-1.0`.

use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;

use super::VideoError;
use super::annexb::AnnexBParser;
pub use super::capture_effects::{RawCameraKiller, RawCameraStream};

/// Resolve `ffmpeg` / `ffprobe` executable path (preferring the binary next to `current_exe()`
/// for bundled Windows/macOS builds, then falling back to system `PATH`).
pub fn resolve_media_tool(name: &str) -> std::path::PathBuf {
    #[cfg(target_os = "windows")]
    let file_name = if name.to_ascii_lowercase().ends_with(".exe") {
        name.to_string()
    } else {
        format!("{name}.exe")
    };
    #[cfg(not(target_os = "windows"))]
    let file_name = name.to_string();

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(&file_name);
        if sibling.is_file() {
            return sibling;
        }
        let in_bin = dir.join("bin").join(&file_name);
        if in_bin.is_file() {
            return in_bin;
        }
    }
    std::path::PathBuf::from(name)
}

/// `ffmpeg` path preferring sibling binary next to current executable, then `PATH` fallback.
pub fn ffmpeg_executable() -> std::path::PathBuf {
    resolve_media_tool("ffmpeg")
}

/// Hide the CMD console window when spawning `ffmpeg` child processes on Windows GUI (`windows_subsystem = "windows"`).
pub fn apply_no_window(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt as _;
        cmd.creation_flags(0x0800_0000);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = cmd;
}

/// Build OS-compatible `ffmpeg` camera input args + scale filter pair:
/// - `linux`: `-f v4l2 -video_size WxH -i <dev>` (preserves tuned V4L2 behavior).
/// - `windows`: `-f dshow -rtbufsize 64M -i video=<name>` + scale/pad to `WxH` `yuv420p`
///   (avoid forcing `-video_size` on `dshow` as 720p/1080p-only Windows UVC webcams reject `640x480`).
/// - `macos`: `-f avfoundation -framerate 30 -i <idx>:none` + scale/pad to `WxH` `yuv420p`.
pub fn camera_input_and_filter_args(
    os: &str,
    device: &str,
    width: u32,
    height: u32,
    realtime_pts: bool,
) -> (Vec<String>, Option<String>) {
    camera_input_and_filter_args_with_pixfmt(os, device, width, height, realtime_pts, None)
}

/// Variant of [`camera_input_and_filter_args`] allowing an explicit macOS `avfoundation`
/// `-pixel_format` (e.g. `"nv12"` with fallback to `"uyvy422"`).
pub fn camera_input_and_filter_args_with_pixfmt(
    os: &str,
    device: &str,
    width: u32,
    height: u32,
    realtime_pts: bool,
    mac_pix_fmt: Option<&str>,
) -> (Vec<String>, Option<String>) {
    let scale_pad = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease,\
pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,format=yuv420p{}",
        if realtime_pts {
            ",setpts=PTS-STARTPTS"
        } else {
            ""
        }
    );
    match os {
        "windows" => {
            let clean = device.trim();
            let dshow_in = if clean.starts_with("video=") {
                clean.to_string()
            } else if clean.is_empty() || clean.starts_with("/dev/") {
                "video=Integrated Camera".to_string()
            } else {
                format!("video={clean}")
            };
            (
                vec![
                    "-f".into(),
                    "dshow".into(),
                    "-rtbufsize".into(),
                    "64M".into(),
                    "-i".into(),
                    dshow_in,
                ],
                Some(scale_pad),
            )
        }
        "macos" => {
            let clean = device.trim();
            let av_in = if clean.is_empty() || clean.starts_with("/dev/") {
                "0:none".to_string()
            } else if clean.contains(':') {
                clean.to_string()
            } else {
                format!("{clean}:none")
            };
            let mut args = vec!["-f".into(), "avfoundation".into()];
            if let Some(fmt) = mac_pix_fmt.filter(|s| !s.trim().is_empty()) {
                args.push("-pixel_format".into());
                args.push(fmt.trim().to_string());
            }
            args.extend(["-framerate".into(), "30".into(), "-i".into(), av_in]);
            (args, Some(scale_pad))
        }
        _ => (
            vec![
                "-f".into(),
                "v4l2".into(),
                "-video_size".into(),
                format!("{width}x{height}"),
                "-i".into(),
                device.to_string(),
            ],
            if realtime_pts {
                Some("setpts=PTS-STARTPTS".into())
            } else {
                None
            },
        ),
    }
}

/// Build OS-compatible `ffmpeg` raw RGB24 camera input args + scale/pad/format filter.
pub fn raw_camera_input_and_filter_args(
    os: &str,
    device: &str,
    width: u32,
    height: u32,
    mac_pix_fmt: Option<&str>,
) -> (Vec<String>, String) {
    let (in_args, _) =
        camera_input_and_filter_args_with_pixfmt(os, device, width, height, true, mac_pix_fmt);
    let vf = format!(
        "scale={width}:{height}:force_original_aspect_ratio=decrease,\
pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,format=rgb24,setpts=PTS-STARTPTS"
    );
    (in_args, vf)
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn clear_cloexec_pre_exec(cmd: &mut Command, raw_fd: std::os::unix::io::RawFd) {
    use std::os::unix::process::CommandExt;
    // SAFETY: `pre_exec` runs between `fork` and `exec` in the child process;
    // `libc::fcntl(F_GETFD / F_SETFD)` is async-signal-safe and clears `FD_CLOEXEC`
    // only on the duplicated PipeWire fd so `gst-launch-1.0` inherits it across `exec`.
    unsafe {
        cmd.pre_exec(move || {
            let flags = libc::fcntl(raw_fd, libc::F_GETFD);
            if flags >= 0 {
                libc::fcntl(raw_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC);
            }
            Ok(())
        });
    }
}

pub struct VideoCapture {
    /// H.264 NAL units (with Annex-B start codes).
    pub nals: Receiver<Vec<u8>>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) child: Arc<Mutex<Option<Child>>>,
    pub(crate) aux_child: Arc<Mutex<Option<Child>>>,
}

impl VideoCapture {
    fn spawn_camera_once(
        device: &str,
        width: u32,
        height: u32,
        fps: u32,
        mac_pix_fmt: Option<&str>,
    ) -> Result<Child, VideoError> {
        let gop = (fps * 2).max(15).to_string();
        let fps_s = fps.max(10).to_string();
        let (in_args, vf_opt) = camera_input_and_filter_args_with_pixfmt(
            std::env::consts::OS,
            device,
            width,
            height,
            false,
            mac_pix_fmt,
        );
        // Set `-r <fps>` on the encoder side (avoid forcing `-framerate` on v4l2 so 30fps webcams
        // don't reject 15fps). Enable `aud=1:repeat-headers=1` to emit complete Access Units.
        let mut cmd = Command::new(ffmpeg_executable());
        apply_no_window(&mut cmd);
        cmd.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
        cmd.args(&in_args);
        if let Some(vf) = vf_opt.as_deref() {
            cmd.args(["-vf", vf]);
        }
        cmd.args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-profile:v",
            "baseline",
            "-level",
            "3.1",
            "-pix_fmt",
            "yuv420p",
            "-r",
            &fps_s,
            "-g",
            &gop,
            "-keyint_min",
            &fps_s,
            "-x264-params",
            "aud=1:repeat-headers=1:annexb=1:bframes=0:scenecut=0",
            "-b:v",
            "700k",
            "-maxrate",
            "950k",
            "-bufsize",
            "1200k",
            "-f",
            "h264",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

        Ok(cmd.spawn()?)
    }

    pub fn start(device: &str, width: u32, height: u32, fps: u32) -> Result<Self, VideoError> {
        #[cfg(target_os = "macos")]
        {
            Self::start_macos_with_pixfmt_fallback(
                |fmt| Self::spawn_camera_once(device, width, height, fps, fmt),
                "ffmpeg camera",
                60,
                8192,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let child = Self::spawn_camera_once(device, width, height, fps, None)?;
            Self::from_spawned_h264_child(child, "ffmpeg camera", 60, 8192)
        }
    }

    fn spawn_realtime_once(
        device: &str,
        width: u32,
        height: u32,
        fps: u32,
        mac_pix_fmt: Option<&str>,
    ) -> Result<Child, VideoError> {
        let fps_clamped = fps.clamp(12, 24);
        let gop = ((fps_clamped * 3) / 2).clamp(18, 30).to_string();
        let keyint_min = (fps_clamped / 2).clamp(8, 15).to_string();
        let (in_args, vf_opt) = camera_input_and_filter_args_with_pixfmt(
            std::env::consts::OS,
            device,
            width,
            height,
            true,
            mac_pix_fmt,
        );
        let mut cmd = Command::new(ffmpeg_executable());
        apply_no_window(&mut cmd);
        cmd.args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-fflags",
            "nobuffer",
            "-flags",
            "low_delay",
            "-use_wallclock_as_timestamps",
            "1",
        ]);
        cmd.args(&in_args);
        if let Some(vf) = vf_opt.as_deref() {
            cmd.args(["-vf", vf]);
        }
        cmd.args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-profile:v",
            "baseline",
            "-level",
            "3.1",
            "-pix_fmt",
            "yuv420p",
            "-fps_mode",
            "passthrough",
            "-g",
            &gop,
            "-keyint_min",
            &keyint_min,
            "-force_key_frames",
            "expr:gte(t,n_forced*1.5)",
            "-x264-params",
            "aud=1:repeat-headers=1:annexb=1:bframes=0:scenecut=0:rc-lookahead=0:sync-lookahead=0:slices=1:threads=1:vbv-maxrate=750:vbv-bufsize=400",
            "-b:v",
            "600k",
            "-maxrate",
            "750k",
            "-bufsize",
            "400k",
            "-flush_packets",
            "1",
            "-f",
            "h264",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

        Ok(cmd.spawn()?)
    }

    /// Low-latency H.264 capture dedicated to group calls (leaves 1-on-1 `VideoCapture::start`
    /// untouched): paces frames at the webcam's native cadence and forces keyframes every 1.5s.
    pub fn start_realtime(
        device: &str,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<Self, VideoError> {
        #[cfg(target_os = "macos")]
        {
            Self::start_macos_with_pixfmt_fallback(
                |fmt| Self::spawn_realtime_once(device, width, height, fps, fmt),
                "ffmpeg realtime camera",
                16,
                4096,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let child = Self::spawn_realtime_once(device, width, height, fps, None)?;
            Self::from_spawned_h264_child(child, "ffmpeg realtime camera", 16, 4096)
        }
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn start_macos_with_pixfmt_fallback<F>(
        mut spawn_fn: F,
        label: &str,
        channel_cap: usize,
        read_buf_len: usize,
    ) -> Result<Self, VideoError>
    where
        F: FnMut(Option<&str>) -> Result<Child, VideoError>,
    {
        for pix_fmt in [Some("nv12"), Some("uyvy422")] {
            let mut child = spawn_fn(pix_fmt)?;
            std::thread::sleep(std::time::Duration::from_millis(250));
            match child.try_wait() {
                Ok(Some(_)) => {
                    // Immediate exit on nv12 negotiation failure -> retry with uyvy422.
                    let _ = child.wait();
                    continue;
                }
                Ok(None) => {
                    return Self::from_spawned_h264_child(child, label, channel_cap, read_buf_len);
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    continue;
                }
            }
        }
        let child = spawn_fn(None)?;
        Self::from_spawned_h264_child(child, label, channel_cap, read_buf_len)
    }

    /// Linux screen/window capture via PipeWire fd + node_id from xdg-desktop-portal
    /// ScreenCast, using `gst-launch-1.0 pipewiresrc` -> low-latency H.264 Annex-B baseline.
    #[cfg(target_os = "linux")]
    pub fn start_screen_pipewire(
        fd: std::os::unix::io::OwnedFd,
        node_id: u32,
        max_w: u32,
        fps: u32,
    ) -> Result<Self, VideoError> {
        use std::os::unix::io::AsRawFd;

        let has_plugin = |name: &str| -> bool {
            Command::new("gst-inspect-1.0")
                .arg(name)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        };
        if !has_plugin("pipewiresrc") {
            return Err(VideoError::Msg(
                "missing GStreamer pipewiresrc plugin (gstreamer1-plugin-pipewire)".into(),
            ));
        }
        let fps = fps.clamp(8, 30);
        let target_w = max_w.clamp(640, 1280) & !15;
        let target_h = ((target_w * 9) / 16) & !15;
        let gop = ((fps * 3) / 2).clamp(15, 30);
        let enc_args: Vec<String> = if has_plugin("x264enc") {
            vec![
                "x264enc".into(),
                "tune=zerolatency".into(),
                "speed-preset=ultrafast".into(),
                "bitrate=750".into(),
                "vbv-buf-capacity=400".into(),
                "sliced-threads=false".into(),
                "byte-stream=true".into(),
                format!("key-int-max={gop}"),
                "bframes=0".into(),
                "option-string=repeat-headers=1:aud=1:slices=1:scenecut=0".into(),
            ]
        } else if has_plugin("openh264enc") {
            vec![
                "openh264enc".into(),
                "rate-control=bitrate".into(),
                "bitrate=700000".into(),
                "max-bitrate=900000".into(),
                "complexity=low".into(),
                "multi-thread=1".into(),
                "slice-mode=n-slices".into(),
                "num-slices=1".into(),
                "enable-frame-skip=true".into(),
                format!("gop-size={gop}"),
            ]
        } else {
            return Err(VideoError::Msg(
                "missing GStreamer H.264 encoder (x264enc or openh264enc)".into(),
            ));
        };

        let raw_fd = fd.as_raw_fd();
        let mut cmd = Command::new("gst-launch-1.0");
        cmd.args([
            "-q",
            "pipewiresrc",
            &format!("fd={raw_fd}"),
            &format!("path={node_id}"),
            "do-timestamp=true",
            "keepalive-time=1000",
            "!",
            "videorate",
            "!",
            &format!("video/x-raw,framerate={fps}/1"),
            "!",
            "videoscale",
            "add-borders=true",
            "!",
            &format!("video/x-raw,width={target_w},height={target_h}"),
            "!",
            "videoconvert",
            "!",
            "video/x-raw,format=I420",
            "!",
        ]);
        cmd.args(&enc_args);
        cmd.args([
            "!",
            "h264parse",
            "config-interval=-1",
            "!",
            "video/x-h264,stream-format=byte-stream,alignment=au,profile=constrained-baseline",
            "!",
            "fdsink",
            "fd=1",
        ]);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        clear_cloexec_pre_exec(&mut cmd, raw_fd);

        let c = cmd
            .spawn()
            .map_err(|e| VideoError::Msg(format!("failed to spawn gst-launch-1.0: {e}")))?;
        drop(fd);

        Self::from_spawned_h264_child(c, "gst-launch-1.0", 16, 8192)
    }

    /// X11 screen capture fallback (`ffmpeg -f x11grab`) for environments without portal ScreenCast.
    #[cfg(target_os = "linux")]
    pub fn start_screen_x11(max_w: u32, fps: u32) -> Result<Self, VideoError> {
        let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0.0".into());
        let fps = fps.clamp(8, 30);
        let max_w = max_w.clamp(640, 1920);
        let gop = (fps * 3).max(30);
        let scale_filter = format!("scale='min({max_w},iw)':-2,format=yuv420p");
        let c = Command::new(ffmpeg_executable())
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "x11grab",
                "-framerate",
                &fps.to_string(),
                "-i",
                &display,
                "-vf",
                &scale_filter,
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-profile:v",
                "baseline",
                "-g",
                &gop.to_string(),
                "-b:v",
                "1500k",
                "-f",
                "h264",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| VideoError::Msg(format!("failed to spawn ffmpeg x11grab: {e}")))?;

        Self::from_spawned_h264_child(c, "ffmpeg x11grab", 16, 8192)
    }

    /// Windows screen capture (`ffmpeg -f gdigrab -i desktop`) -> H.264 Annex-B baseline single-slice.
    #[cfg(target_os = "windows")]
    pub fn start_screen_windows(max_w: u32, fps: u32) -> Result<Self, VideoError> {
        let fps = fps.clamp(8, 30);
        let max_w = max_w.clamp(640, 1920) & !1;
        let gop = ((fps * 3) / 2).clamp(15, 30).to_string();
        let scale_filter = format!("scale='min({max_w},iw)':-2,format=yuv420p");
        let mut cmd = Command::new(ffmpeg_executable());
        apply_no_window(&mut cmd);
        let c = cmd
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "gdigrab",
                "-framerate",
                &fps.to_string(),
                "-draw_mouse",
                "1",
                "-i",
                "desktop",
                "-vf",
                &scale_filter,
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-profile:v",
                "baseline",
                "-g",
                &gop,
                "-x264-params",
                "aud=1:repeat-headers=1:annexb=1:bframes=0:scenecut=0:slices=1",
                "-b:v",
                "1100k",
                "-maxrate",
                "1400k",
                "-bufsize",
                "800k",
                "-f",
                "h264",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| {
                VideoError::Msg(format!(
                    "failed to spawn ffmpeg gdigrab (install ffmpeg in PATH): {e}"
                ))
            })?;

        Self::from_spawned_h264_child(c, "ffmpeg gdigrab", 16, 8192)
    }

    /// macOS screen capture (`ffmpeg -f avfoundation`) -> H.264 Annex-B baseline single-slice.
    #[cfg(target_os = "macos")]
    pub fn start_screen_macos(max_w: u32, fps: u32) -> Result<Self, VideoError> {
        let fps = fps.clamp(8, 30);
        let max_w = max_w.clamp(640, 1920) & !1;
        let gop = ((fps * 3) / 2).clamp(15, 30).to_string();
        let screen_input = super::devices::macos::detect_macos_avfoundation_screen_input();
        let scale_filter = format!("scale='min({max_w},iw)':-2,format=yuv420p");
        let c = Command::new(ffmpeg_executable())
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "avfoundation",
                "-framerate",
                &fps.to_string(),
                "-capture_cursor",
                "1",
                "-i",
                &screen_input,
                "-vf",
                &scale_filter,
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-tune",
                "zerolatency",
                "-profile:v",
                "baseline",
                "-g",
                &gop,
                "-x264-params",
                "aud=1:repeat-headers=1:annexb=1:bframes=0:scenecut=0:slices=1",
                "-b:v",
                "1100k",
                "-maxrate",
                "1400k",
                "-bufsize",
                "800k",
                "-f",
                "h264",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| VideoError::Msg(format!("failed to spawn ffmpeg avfoundation: {e}")))?;

        Self::from_spawned_h264_child(c, "ffmpeg avfoundation", 16, 8192)
    }

    pub(crate) fn from_spawned_h264_child(
        mut c: Child,
        label: &str,
        channel_cap: usize,
        read_buf_len: usize,
    ) -> Result<Self, VideoError> {
        let mut stdout = c
            .stdout
            .take()
            .ok_or_else(|| VideoError::Msg(format!("{label} stdout pipe missing")))?;
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = sync_channel::<Vec<u8>>(channel_cap);
        let child = Arc::new(Mutex::new(Some(c)));
        let aux_child = Arc::new(Mutex::new(None));
        let stop2 = stop.clone();
        thread::spawn(move || {
            let mut parser = AnnexBParser::new();
            let mut buf = vec![0u8; read_buf_len];
            loop {
                if stop2.load(Ordering::Relaxed) {
                    break;
                }
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        for nal in parser.push(&buf[..n]) {
                            if tx.send(nal).is_err() {
                                return;
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
            for nal in parser.flush() {
                let _ = tx.send(nal);
            }
        });
        Ok(Self {
            nals: rx,
            stop,
            child,
            aux_child,
        })
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut c) = self
            .aux_child
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(mut c) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for VideoCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_args_per_os_format_cleanly() {
        let (lin, lin_vf) = camera_input_and_filter_args("linux", "/dev/video0", 640, 480, true);
        assert_eq!(
            lin,
            vec!["-f", "v4l2", "-video_size", "640x480", "-i", "/dev/video0"]
        );
        assert_eq!(lin_vf.as_deref(), Some("setpts=PTS-STARTPTS"));

        let (win, win_vf) =
            camera_input_and_filter_args("windows", "HD Pro Webcam C920", 640, 480, true);
        assert_eq!(
            win,
            vec![
                "-f",
                "dshow",
                "-rtbufsize",
                "64M",
                "-i",
                "video=HD Pro Webcam C920"
            ]
        );
        assert!(win_vf.unwrap().contains("scale=640:480"));

        let (mac, mac_vf) = camera_input_and_filter_args("macos", "0", 640, 480, false);
        assert_eq!(
            mac,
            vec!["-f", "avfoundation", "-framerate", "30", "-i", "0:none"]
        );
        assert!(mac_vf.unwrap().contains("format=yuv420p"));

        let (mac_nv12, _) =
            camera_input_and_filter_args_with_pixfmt("macos", "0", 640, 480, false, Some("nv12"));
        assert_eq!(
            mac_nv12,
            vec![
                "-f",
                "avfoundation",
                "-pixel_format",
                "nv12",
                "-framerate",
                "30",
                "-i",
                "0:none"
            ]
        );
        let (mac_uyvy, _) = camera_input_and_filter_args_with_pixfmt(
            "macos",
            "0",
            640,
            480,
            false,
            Some("uyvy422"),
        );
        assert_eq!(
            mac_uyvy,
            vec![
                "-f",
                "avfoundation",
                "-pixel_format",
                "uyvy422",
                "-framerate",
                "30",
                "-i",
                "0:none"
            ]
        );

        let (raw_lin, raw_vf) =
            raw_camera_input_and_filter_args("linux", "/dev/video0", 640, 480, None);
        assert_eq!(
            raw_lin,
            vec!["-f", "v4l2", "-video_size", "640x480", "-i", "/dev/video0"]
        );
        assert!(raw_vf.contains("format=rgb24"));
        assert!(raw_vf.contains("scale=640:480"));
    }
}
