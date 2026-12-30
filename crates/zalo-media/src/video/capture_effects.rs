//! Raw RGB24 camera capture stream (`RawCameraStream`) and CPU effects -> H.264 encoder
//! pipeline (`VideoCapture::start_realtime_with_effects`).
//!
//! 100% safe Rust.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::thread;

use zalo_domain::model::call::VideoEffectsConfig;

use super::VideoError;
use super::capture::{
    VideoCapture, apply_no_window, ffmpeg_executable, raw_camera_input_and_filter_args,
};
use super::effects::{
    PresetBgLoader, VbgFallbackCallback, VideoEffectsProcessor, apply_video_effects,
};

/// Cloneable kill/reap handle for terminating a blocking [`RawCameraStream`] immediately
/// from outside the reader thread (e.g., on settings preview teardown).
#[derive(Clone)]
pub struct RawCameraKiller {
    child: Arc<Mutex<Option<Child>>>,
}

impl RawCameraKiller {
    pub fn kill(&self) {
        if let Some(mut c) = self.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Raw RGB24 camera capture stream used both for live Settings preview and as the input
/// stage for [`VideoCapture::start_realtime_with_effects`].
pub struct RawCameraStream {
    width: u32,
    height: u32,
    stdout: Option<ChildStdout>,
    child: Arc<Mutex<Option<Child>>>,
}

impl RawCameraStream {
    fn spawn_once(
        device: &str,
        width: u32,
        height: u32,
        fps: u32,
        mac_pix_fmt: Option<&str>,
    ) -> Result<Child, VideoError> {
        let fps_s = fps.clamp(10, 30).to_string();
        let (in_args, vf) = raw_camera_input_and_filter_args(
            std::env::consts::OS,
            device,
            width,
            height,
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
        ]);
        cmd.args(&in_args);
        cmd.args([
            "-vf", &vf, "-r", &fps_s, "-f", "rawvideo", "-pix_fmt", "rgb24", "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

        Ok(cmd.spawn()?)
    }

    pub fn open(device: &str, width: u32, height: u32, fps: u32) -> Result<Self, VideoError> {
        if width == 0 || height == 0 {
            return Err(VideoError::Msg("camera dimensions must be positive".into()));
        }
        #[cfg(target_os = "macos")]
        let mut child = {
            let mut chosen: Option<Child> = None;
            for fmt in [Some("nv12"), Some("uyvy422")] {
                let mut c = Self::spawn_once(device, width, height, fps, fmt)?;
                std::thread::sleep(std::time::Duration::from_millis(250));
                match c.try_wait() {
                    Ok(Some(_)) => {
                        let _ = c.wait();
                    }
                    Ok(None) => {
                        chosen = Some(c);
                        break;
                    }
                    Err(_) => {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                }
            }
            match chosen {
                Some(c) => c,
                None => Self::spawn_once(device, width, height, fps, None)?,
            }
        };
        #[cfg(not(target_os = "macos"))]
        let mut child = Self::spawn_once(device, width, height, fps, None)?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| VideoError::Msg("raw camera stdout pipe missing".into()))?;
        Ok(Self {
            width,
            height,
            stdout: Some(stdout),
            child: Arc::new(Mutex::new(Some(child))),
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn frame_byte_len(&self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(3)
    }

    /// Read one exact RGB24 frame into `buf` (must be at least `self.frame_byte_len()` bytes).
    /// Returns `Ok(false)` on clean EOF.
    pub fn read_frame(&mut self, buf: &mut [u8]) -> Result<bool, VideoError> {
        let len = self.frame_byte_len();
        if buf.len() < len {
            return Err(VideoError::Msg("rgb24 read buffer too small".into()));
        }
        let Some(stdout) = self.stdout.as_mut() else {
            return Ok(false);
        };
        match stdout.read_exact(&mut buf[..len]) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
            Err(e) => Err(VideoError::Io(e)),
        }
    }

    pub fn killer(&self) -> RawCameraKiller {
        RawCameraKiller {
            child: self.child.clone(),
        }
    }

    pub fn stop(&mut self) {
        self.stdout.take();
        self.killer().kill();
    }
}

impl Drop for RawCameraStream {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Parameters for [`VideoCapture::start_realtime_with_effects_config`].
pub struct RealtimeEffectsCaptureConfig<'a> {
    pub device: &'a str,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub effects: Arc<Mutex<VideoEffectsConfig>>,
    pub seg_model_path: Option<PathBuf>,
    pub preset_loader: Option<PresetBgLoader>,
    pub on_fallback: Option<VbgFallbackCallback>,
}

impl VideoCapture {
    /// Low-latency H.264 capture with live CPU effects (`mirror`, color filters, virtual
    /// background): reads `rgb24` frames from [`RawCameraStream`], applies `effects`, and pipes
    /// into `ffmpeg -f rawvideo -pix_fmt rgb24 -c:v libx264 ... -f h264 -`.
    pub fn start_realtime_with_effects(
        device: &str,
        width: u32,
        height: u32,
        fps: u32,
        effects: Arc<Mutex<VideoEffectsConfig>>,
        seg_model_path: Option<PathBuf>,
        preset_loader: Option<PresetBgLoader>,
    ) -> Result<Self, VideoError> {
        Self::start_realtime_with_effects_config(RealtimeEffectsCaptureConfig {
            device,
            width,
            height,
            fps,
            effects,
            seg_model_path,
            preset_loader,
            on_fallback: None,
        })
    }

    /// Start H.264 capture with live CPU effects and optional virtual-background fallback callback.
    pub fn start_realtime_with_effects_config(
        cfg: RealtimeEffectsCaptureConfig<'_>,
    ) -> Result<Self, VideoError> {
        let RealtimeEffectsCaptureConfig {
            device,
            width,
            height,
            fps,
            effects,
            seg_model_path,
            preset_loader,
            on_fallback,
        } = cfg;
        let mut raw = RawCameraStream::open(device, width, height, fps)?;
        let fps_clamped = fps.clamp(12, 24);
        let gop = ((fps_clamped * 3) / 2).clamp(18, 30).to_string();
        let keyint_min = (fps_clamped / 2).clamp(8, 15).to_string();
        let size_arg = format!("{width}x{height}");
        let fps_arg = fps_clamped.to_string();

        let mut enc_cmd = Command::new(ffmpeg_executable());
        apply_no_window(&mut enc_cmd);
        enc_cmd
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-fflags",
                "nobuffer",
                "-flags",
                "low_delay",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-s",
                &size_arg,
                "-r",
                &fps_arg,
                "-i",
                "-",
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
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        let mut enc_child = enc_cmd.spawn()?;
        let mut enc_stdin = enc_child
            .stdin
            .take()
            .ok_or_else(|| VideoError::Msg("ffmpeg effects encoder stdin missing".into()))?;
        let mut cap = Self::from_spawned_h264_child(enc_child, "ffmpeg effects camera", 16, 4096)?;
        cap.aux_child = raw.child.clone();

        let stop_flag = cap.stop.clone();
        thread::spawn(move || {
            let mut proc = VideoEffectsProcessor::new(seg_model_path, preset_loader);
            proc.set_on_fallback(on_fallback);
            let mut frame = vec![0u8; raw.frame_byte_len()];
            while !stop_flag.load(Ordering::Relaxed) {
                match raw.read_frame(&mut frame) {
                    Ok(true) => {
                        let cfg = effects.lock().map(|g| g.clone()).unwrap_or_default();
                        apply_video_effects(&mut frame, width, height, &cfg, &mut proc);
                        if enc_stdin.write_all(&frame).is_err() {
                            break;
                        }
                    }
                    Ok(false) | Err(_) => break,
                }
            }
            drop(enc_stdin);
            raw.stop();
        });

        Ok(cap)
    }
}
