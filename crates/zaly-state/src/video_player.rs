//! Cross-platform live video player (Linux / macOS / Windows) for GPUI Lightbox.
//!
//! Primary embedded Pure-Rust pipeline (zero external `ffmpeg` required):
//! - Demux MP4 (`symphonia` `isomp4`) + decode H.264 frames in-process (`openh264`),
//!   swizzle RGBA -> BGRA directly into `gpui::RenderImage`.
//! - Decode & play synchronized AAC/MP3/PCM audio via `symphonia` + `cpal`.
//!
//! Optional fallback: non-H.264 containers (HEVC, VP9, AV1, MKV, WebM) fall back to
//! `video_player_ffmpeg` when an external `ffmpeg` binary is available, or show a clean
//! localized prompt to open the video in the system player.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::SmallVec;
use zalo_engine::media::mp4::{
    Mp4AudioReader, Mp4VideoReader, probe_mp4, resample_interleaved_f32,
};

use crate::video_player_ffmpeg;

/// Sentinel error code emitted when a video uses a non-H.264 codec and external `ffmpeg` is absent.
pub const VIDEO_UNSUPPORTED_CODEC_ERR: &str = "__VIDEO_UNSUPPORTED_CODEC__";
/// Sentinel error code emitted when a video file yields 0 frames or is corrupt/empty.
pub const VIDEO_CORRUPT_OR_EMPTY_ERR: &str = "__VIDEO_CORRUPT_OR_EMPTY__";

/// Video/audio stream metadata obtained from the embedded MP4 prober or optional `ffprobe`.
#[derive(Clone, Debug)]
pub struct VideoProbe {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub has_audio: bool,
    pub embedded_video: bool,
    pub embedded_audio: bool,
    pub corrupt_or_empty: bool,
}

impl Default for VideoProbe {
    fn default() -> Self {
        Self {
            width: 640,
            height: 360,
            fps: 30.0,
            duration: 0.0,
            has_audio: true,
            embedded_video: false,
            embedded_audio: false,
            corrupt_or_empty: false,
        }
    }
}

/// Snapshot of current playback state for low-lock 60/120Hz rendering in GPUI `LightboxView`.
#[derive(Clone, Default)]
pub struct VideoSnapshot {
    pub frame: Option<Arc<RenderImage>>,
    pub frame_seq: u64,
    pub width: u32,
    pub height: u32,
    pub position: f64,
    pub duration: f64,
    pub playing: bool,
    pub loading: bool,
    pub ended: bool,
    pub muted: bool,
    pub error: Option<String>,
}

#[derive(Default)]
pub(crate) struct SharedState {
    pub(crate) frame: Option<Arc<RenderImage>>,
    pub(crate) stale_frames: Vec<Arc<RenderImage>>,
    pub(crate) frame_seq: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) position: f64,
    pub(crate) duration: f64,
    pub(crate) loading: bool,
    pub(crate) ended: bool,
    pub(crate) error: Option<String>,
}

pub(crate) type ChildSlot = Arc<Mutex<Option<std::process::Child>>>;

pub fn validate_local_video_path(path: &Path) -> Option<PathBuf> {
    let raw = path.to_string_lossy();
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains("://")
        || trimmed.starts_with("\\\\")
        || trimmed.starts_with("//")
    {
        return None;
    }
    let canonical = std::fs::canonicalize(path).ok()?;
    let meta = std::fs::metadata(&canonical).ok()?;
    if !meta.is_file() || meta.len() == 0 {
        return None;
    }
    // Reject playlist/script smuggling before opening the container.
    let mut head = [0u8; 512];
    let mut f = std::fs::File::open(&canonical).ok()?;
    let n = f.read(&mut head).ok()?;
    if n == 0 {
        return None;
    }
    let prefix = String::from_utf8_lossy(&head[..n]);
    let low = prefix.trim_start().to_ascii_lowercase();
    if low.starts_with("#extm3u")
        || low.starts_with("#ext-x-")
        || low.starts_with("ffconcat")
        || low.starts_with("<svg")
        || low.starts_with("<!doctype")
        || low.starts_with("<html")
    {
        return None;
    }
    Some(canonical)
}

/// Delete a corrupt cached video file only if its canonical path resides inside the account's
/// `files_dir` or `thumbs_dir` (never deletes arbitrary user-chosen external files).
pub fn purge_corrupt_cached_video_if_managed(
    path: &Path,
    acct_files_dir: &Path,
    acct_thumbs_dir: &Path,
) -> bool {
    let Ok(canon_file) = std::fs::canonicalize(path) else {
        return false;
    };
    if !canon_file.is_file() {
        return false;
    }
    let in_files =
        std::fs::canonicalize(acct_files_dir).is_ok_and(|root| canon_file.starts_with(root));
    let in_thumbs =
        std::fs::canonicalize(acct_thumbs_dir).is_ok_and(|root| canon_file.starts_with(root));
    if in_files || in_thumbs {
        std::fs::remove_file(&canon_file).is_ok()
    } else {
        false
    }
}

pub(crate) struct VideoDecodeParams {
    pub(crate) path: PathBuf,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) fps: f64,
    pub(crate) start_sec: f64,
    pub(crate) duration: f64,
    pub(crate) my_gen: u64,
    pub(crate) gen_ref: Arc<AtomicU64>,
    pub(crate) playing_ref: Arc<AtomicBool>,
    pub(crate) shared_ref: Arc<Mutex<SharedState>>,
    pub(crate) children_ref: Arc<Mutex<Vec<ChildSlot>>>,
    pub(crate) managed_cache_dirs: Option<(PathBuf, PathBuf)>,
}

/// Live video playback controller (one active playback session at a time).
pub struct VideoPlayer {
    generation: Arc<AtomicU64>,
    playing: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    shared: Arc<Mutex<SharedState>>,
    active_children: Arc<Mutex<Vec<ChildSlot>>>,
    current_path: Option<PathBuf>,
    current_probe: Option<VideoProbe>,
    managed_cache_dirs: Option<(PathBuf, PathBuf)>,
}

impl Default for VideoPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoPlayer {
    pub fn new() -> Self {
        Self {
            generation: Arc::new(AtomicU64::new(0)),
            playing: Arc::new(AtomicBool::new(false)),
            muted: Arc::new(AtomicBool::new(false)),
            shared: Arc::new(Mutex::new(SharedState::default())),
            active_children: Arc::new(Mutex::new(Vec::new())),
            current_path: None,
            current_probe: None,
            managed_cache_dirs: None,
        }
    }

    /// Configure account-managed cache directories so corrupt 0-frame cached videos are auto-purged.
    pub fn set_managed_cache_dirs(&mut self, files_dir: PathBuf, thumbs_dir: PathBuf) {
        self.managed_cache_dirs = Some((files_dir, thumbs_dir));
    }

    pub fn snapshot(&self) -> VideoSnapshot {
        let g = self.shared.lock().ok();
        let playing = self.playing.load(Ordering::Relaxed);
        let muted = self.muted.load(Ordering::Relaxed);
        match g {
            Some(s) => VideoSnapshot {
                frame: s.frame.clone(),
                frame_seq: s.frame_seq,
                width: s.width,
                height: s.height,
                position: s.position,
                duration: s.duration,
                playing,
                loading: s.loading,
                ended: s.ended,
                muted,
                error: s.error.clone(),
            },
            None => VideoSnapshot {
                playing,
                muted,
                ..Default::default()
            },
        }
    }

    pub fn set_loading(&mut self, loading: bool) {
        if let Ok(mut s) = self.shared.lock() {
            s.loading = loading;
            if loading {
                s.error = None;
                s.ended = false;
            }
        }
    }

    pub fn set_error(&mut self, err: String) {
        self.playing.store(false, Ordering::SeqCst);
        if let Ok(mut s) = self.shared.lock() {
            s.loading = false;
            s.error = Some(err);
        }
    }

    /// Stop the current playback session and terminate background decode threads/processes.
    pub fn stop(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.playing.store(false, Ordering::SeqCst);
        video_player_ffmpeg::kill_child_slots(&self.active_children);
        self.current_path = None;
        self.current_probe = None;
        if let Ok(mut s) = self.shared.lock() {
            let mut stale = std::mem::take(&mut s.stale_frames);
            if let Some(old) = s.frame.take() {
                stale.push(old);
            }
            *s = SharedState::default();
            s.stale_frames = stale;
        }
    }

    /// Drain superseded GPU video frames so the UI can release them with `window.drop_image` / `cx.drop_image`.
    pub fn take_stale_frames(&self) -> Vec<Arc<RenderImage>> {
        self.shared
            .lock()
            .map(|mut s| std::mem::take(&mut s.stale_frames))
            .unwrap_or_default()
    }

    /// Open a local video file with a pre-probed metadata descriptor (non-blocking UI path).
    pub fn open_file_with_probe(&mut self, path: PathBuf, probe: VideoProbe, start_sec: f64) {
        self.current_path = Some(path.clone());
        self.current_probe = Some(probe.clone());
        self.start_pipeline(path, probe, start_sec.max(0.0));
    }

    /// Open a local video file and start live playback from `start_sec`.
    pub fn open_file(&mut self, path: PathBuf, start_sec: f64) {
        let probe = probe_video(&path);
        self.open_file_with_probe(path, probe, start_sec);
    }

    pub fn toggle_play(&mut self) {
        let snap = self.snapshot();
        if snap.ended
            && let (Some(path), Some(probe)) =
                (self.current_path.clone(), self.current_probe.clone())
        {
            self.start_pipeline(path, probe, 0.0);
            return;
        }
        let next = !self.playing.load(Ordering::SeqCst);
        self.playing.store(next, Ordering::SeqCst);
    }

    pub fn toggle_mute(&mut self) {
        let next = !self.muted.load(Ordering::SeqCst);
        self.muted.store(next, Ordering::SeqCst);
    }

    pub fn seek(&mut self, target_sec: f64) {
        let (Some(path), Some(probe)) = (self.current_path.clone(), self.current_probe.clone())
        else {
            return;
        };
        let clamped = if probe.duration > 0.0 {
            target_sec.clamp(0.0, (probe.duration - 0.1).max(0.0))
        } else {
            target_sec.max(0.0)
        };
        self.start_pipeline(path, probe, clamped);
    }

    fn start_pipeline(&mut self, path: PathBuf, probe: VideoProbe, start_sec: f64) {
        let Some(canonical) = validate_local_video_path(&path) else {
            self.set_error("invalid or unsafe local video file".to_string());
            return;
        };
        if probe.corrupt_or_empty {
            if let Some((ref files_dir, ref thumbs_dir)) = self.managed_cache_dirs {
                let _ = purge_corrupt_cached_video_if_managed(&canonical, files_dir, thumbs_dir);
            }
            self.set_error(VIDEO_CORRUPT_OR_EMPTY_ERR.to_string());
            return;
        }
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        video_player_ffmpeg::kill_child_slots(&self.active_children);
        self.playing.store(true, Ordering::SeqCst);

        let (dec_w, dec_h) = scaled_even_dims(probe.width, probe.height, 1280);
        let dec_fps = probe.fps.clamp(12.0, 60.0);

        if let Ok(mut s) = self.shared.lock() {
            s.width = dec_w;
            s.height = dec_h;
            s.duration = probe.duration;
            s.position = start_sec;
            s.loading = true;
            s.ended = false;
            s.error = None;
        }

        {
            let use_embedded_video = probe.embedded_video;
            let params = VideoDecodeParams {
                path: canonical.clone(),
                width: dec_w,
                height: dec_h,
                fps: dec_fps,
                start_sec,
                duration: probe.duration,
                my_gen,
                gen_ref: Arc::clone(&self.generation),
                playing_ref: Arc::clone(&self.playing),
                shared_ref: Arc::clone(&self.shared),
                children_ref: Arc::clone(&self.active_children),
                managed_cache_dirs: self.managed_cache_dirs.clone(),
            };
            std::thread::Builder::new()
                .name("zaly-video-dec".to_string())
                .spawn(move || {
                    if use_embedded_video {
                        run_embedded_video_decode_loop(params);
                    } else {
                        video_player_ffmpeg::run_video_decode_loop_with_spawn_err(
                            params,
                            VIDEO_UNSUPPORTED_CODEC_ERR,
                        );
                    }
                })
                .ok();
        }

        if probe.has_audio {
            let use_embedded_audio = probe.embedded_audio;
            let gen_ref = Arc::clone(&self.generation);
            let playing_ref = Arc::clone(&self.playing);
            let muted_ref = Arc::clone(&self.muted);
            let children_ref = Arc::clone(&self.active_children);
            let path_a = canonical;

            std::thread::Builder::new()
                .name("zaly-video-aud".to_string())
                .spawn(move || {
                    if use_embedded_audio {
                        run_embedded_audio_decode_loop(
                            path_a,
                            start_sec,
                            my_gen,
                            gen_ref,
                            playing_ref,
                            muted_ref,
                            children_ref,
                        );
                    } else {
                        video_player_ffmpeg::run_audio_decode_loop(
                            path_a,
                            start_sec,
                            my_gen,
                            gen_ref,
                            playing_ref,
                            muted_ref,
                            children_ref,
                        );
                    }
                })
                .ok();
        }
    }
}

impl Drop for VideoPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn scaled_even_dims(src_w: u32, src_h: u32, max_w: u32) -> (u32, u32) {
    let w = src_w.max(16);
    let h = src_h.max(16);
    let max_long = max_w.max(16);
    let max_short = ((max_long as f64) * 9.0 / 16.0).round().max(16.0) as u32;
    let (limit_w, limit_h) = if w >= h {
        (max_long, max_short)
    } else {
        (max_short, max_long)
    };
    let ratio_w = if w > limit_w {
        limit_w as f64 / w as f64
    } else {
        1.0
    };
    let ratio_h = if h > limit_h {
        limit_h as f64 / h as f64
    } else {
        1.0
    };
    let ratio = ratio_w.min(ratio_h);
    let (tw, th) = if ratio < 1.0 {
        (
            ((w as f64 * ratio).round() as u32).max(16),
            ((h as f64 * ratio).round() as u32).max(16),
        )
    } else {
        (w, h)
    };
    let ew = (tw & !1).max(16);
    let eh = (th & !1).max(16);
    (ew, eh)
}

/// Probe video metadata using the embedded Pure-Rust MP4 demuxer first, falling back to
/// optional `ffprobe` only for non-MP4/non-H.264 containers.
pub fn probe_video(path: &Path) -> VideoProbe {
    let Some(canonical) = validate_local_video_path(path) else {
        return VideoProbe {
            corrupt_or_empty: true,
            ..Default::default()
        };
    };
    if let Ok(mp4) = probe_mp4(&canonical) {
        if mp4.has_video {
            return VideoProbe {
                width: mp4.width,
                height: mp4.height,
                fps: mp4.fps,
                duration: mp4.duration,
                has_audio: mp4.has_audio,
                embedded_video: mp4.video_supported,
                embedded_audio: mp4.audio_decodable,
                corrupt_or_empty: false,
            };
        }
        return VideoProbe {
            corrupt_or_empty: true,
            ..Default::default()
        };
    }
    if let Some(p) = video_player_ffmpeg::probe_with_ffprobe(&canonical) {
        return p;
    }
    let is_mp4_ext = canonical
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("mp4") || e.eq_ignore_ascii_case("m4v"));
    VideoProbe {
        corrupt_or_empty: is_mp4_ext,
        ..Default::default()
    }
}

/// Guarded `probe_video` that returns `None` immediately when `current_lb_gen` has moved past `expected_lb_gen`.
pub fn probe_video_guarded(
    path: &Path,
    expected_lb_gen: u64,
    current_lb_gen: &AtomicU64,
) -> Option<VideoProbe> {
    if current_lb_gen.load(Ordering::SeqCst) != expected_lb_gen {
        return None;
    }
    let probe = probe_video(path);
    if current_lb_gen.load(Ordering::SeqCst) != expected_lb_gen {
        return None;
    }
    Some(probe)
}

/// Validate a downloaded/cached local video file, purging corrupt/0-frame managed cache entries.
pub fn validate_playable_video(
    path: &Path,
    acct_files_dir: &Path,
    acct_thumbs_dir: &Path,
) -> Result<PathBuf, String> {
    let Some(canonical) = validate_local_video_path(path) else {
        let _ = purge_corrupt_cached_video_if_managed(path, acct_files_dir, acct_thumbs_dir);
        return Err(VIDEO_CORRUPT_OR_EMPTY_ERR.to_string());
    };
    let probe = probe_video(&canonical);
    if probe.corrupt_or_empty {
        let _ = purge_corrupt_cached_video_if_managed(&canonical, acct_files_dir, acct_thumbs_dir);
        return Err(VIDEO_CORRUPT_OR_EMPTY_ERR.to_string());
    }
    if probe.embedded_video {
        let first_frame_ok = Mp4VideoReader::open(&canonical, 0.0)
            .ok()
            .and_then(|mut r| r.next_frame(320).ok().flatten())
            .is_some();
        if !first_frame_ok {
            let _ =
                purge_corrupt_cached_video_if_managed(&canonical, acct_files_dir, acct_thumbs_dir);
            return Err(VIDEO_CORRUPT_OR_EMPTY_ERR.to_string());
        }
    }
    Ok(canonical)
}

fn swizzle_rgba_to_bgra_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
}

fn run_embedded_video_decode_loop(params: VideoDecodeParams) {
    let mut reader = match Mp4VideoReader::open(&params.path, params.start_sec) {
        Ok(r) => r,
        Err(_) => {
            let spawn_err = match probe_mp4(&params.path) {
                Ok(mp4) if mp4.has_video && !mp4.video_supported => VIDEO_UNSUPPORTED_CODEC_ERR,
                _ => VIDEO_CORRUPT_OR_EMPTY_ERR,
            };
            video_player_ffmpeg::run_video_decode_loop_with_spawn_err(params, spawn_err);
            return;
        }
    };

    let VideoDecodeParams {
        path,
        width,
        height,
        fps,
        start_sec,
        duration,
        my_gen,
        gen_ref,
        playing_ref,
        shared_ref,
        children_ref,
        managed_cache_dirs,
    } = params;

    let max_dim = width.max(height).clamp(320, 1280);
    let frame_period = Duration::from_secs_f64(1.0 / fps.max(1.0));
    let mut frame_idx: u64 = 0;
    let mut first_pts: Option<f64> = None;
    let mut playback_origin = Instant::now();
    let mut paused_accum = Duration::ZERO;

    loop {
        if gen_ref.load(Ordering::SeqCst) != my_gen {
            break;
        }

        if !playing_ref.load(Ordering::SeqCst) {
            let pause_start = Instant::now();
            while !playing_ref.load(Ordering::SeqCst) && gen_ref.load(Ordering::SeqCst) == my_gen {
                std::thread::sleep(Duration::from_millis(16));
            }
            paused_accum += pause_start.elapsed();
            if gen_ref.load(Ordering::SeqCst) != my_gen {
                break;
            }
        }

        let next = match reader.next_frame(max_dim) {
            Ok(Some(f)) => f,
            Ok(None) => {
                if gen_ref.load(Ordering::SeqCst) == my_gen {
                    if frame_idx == 0 {
                        // Zero frames decoded in-process: try optional system ffmpeg before surfacing corrupt/empty error.
                        video_player_ffmpeg::run_video_decode_loop_with_spawn_err(
                            VideoDecodeParams {
                                path,
                                width,
                                height,
                                fps,
                                start_sec,
                                duration,
                                my_gen,
                                gen_ref,
                                playing_ref,
                                shared_ref,
                                children_ref,
                                managed_cache_dirs,
                            },
                            VIDEO_CORRUPT_OR_EMPTY_ERR,
                        );
                        return;
                    }
                    playing_ref.store(false, Ordering::SeqCst);
                    if let Ok(mut s) = shared_ref.lock() {
                        s.loading = false;
                        s.ended = true;
                        if duration > 0.0 {
                            s.position = duration;
                        }
                    }
                }
                break;
            }
            Err(_) => {
                if gen_ref.load(Ordering::SeqCst) == my_gen {
                    if frame_idx == 0 {
                        video_player_ffmpeg::run_video_decode_loop_with_spawn_err(
                            VideoDecodeParams {
                                path,
                                width,
                                height,
                                fps,
                                start_sec,
                                duration,
                                my_gen,
                                gen_ref,
                                playing_ref,
                                shared_ref,
                                children_ref,
                                managed_cache_dirs,
                            },
                            VIDEO_CORRUPT_OR_EMPTY_ERR,
                        );
                        return;
                    }
                    playing_ref.store(false, Ordering::SeqCst);
                    if let Ok(mut s) = shared_ref.lock() {
                        s.loading = false;
                        s.error = Some(VIDEO_UNSUPPORTED_CODEC_ERR.to_string());
                    }
                }
                break;
            }
        };

        let mut bgra = next.rgba;
        swizzle_rgba_to_bgra_in_place(&mut bgra);

        if frame_idx == 0 {
            playback_origin = Instant::now();
            paused_accum = Duration::ZERO;
            first_pts = Some(next.pts_secs);
        } else {
            let target_secs = first_pts
                .map(|p0| (next.pts_secs - p0).max(0.0))
                .filter(|&d| d.is_finite() && d > 0.0 && d < 36_000.0)
                .unwrap_or(frame_period.as_secs_f64() * (frame_idx as f64));
            let target = Duration::from_secs_f64(target_secs);
            let elapsed = playback_origin.elapsed().saturating_sub(paused_accum);
            if target > elapsed {
                let mut rem = target - elapsed;
                while rem > Duration::ZERO && gen_ref.load(Ordering::SeqCst) == my_gen {
                    let step = rem.min(Duration::from_millis(12));
                    std::thread::sleep(step);
                    rem = rem.saturating_sub(step);
                }
            }
        }

        if gen_ref.load(Ordering::SeqCst) != my_gen {
            break;
        }

        if let Some(img) = RgbaImage::from_raw(next.width, next.height, bgra) {
            let mut frames = SmallVec::<[Frame; 1]>::new();
            frames.push(Frame::new(img));
            let render_img = Arc::new(RenderImage::new(frames));
            let pos = if next.pts_secs > 0.0 && next.pts_secs.is_finite() {
                next.pts_secs
            } else {
                start_sec + (frame_idx as f64 / fps.max(1.0))
            };
            if let Ok(mut s) = shared_ref.lock() {
                if let Some(prev) = s.frame.replace(render_img) {
                    s.stale_frames.push(prev);
                }
                s.width = next.width;
                s.height = next.height;
                s.frame_seq = s.frame_seq.wrapping_add(1);
                s.position = if duration > 0.0 {
                    pos.min(duration)
                } else {
                    pos
                };
                s.loading = false;
            }
        }

        frame_idx = frame_idx.saturating_add(1);
    }
}

fn run_embedded_audio_decode_loop(
    path: PathBuf,
    start_sec: f64,
    my_gen: u64,
    gen_ref: Arc<AtomicU64>,
    playing_ref: Arc<AtomicBool>,
    muted_ref: Arc<AtomicBool>,
    children_ref: Arc<Mutex<Vec<ChildSlot>>>,
) {
    let mut reader = match Mp4AudioReader::open(&path, start_sec) {
        Ok(r) => r,
        Err(_) => {
            video_player_ffmpeg::run_audio_decode_loop(
                path,
                start_sec,
                my_gen,
                gen_ref,
                playing_ref,
                muted_ref,
                children_ref,
            );
            return;
        }
    };

    let host = cpal::default_host();
    let Some(device) = host.default_output_device() else {
        return;
    };
    let Ok(def_cfg) = device.default_output_config() else {
        return;
    };
    let sample_rate = def_cfg.sample_rate().max(8000);
    let channels = def_cfg.channels().clamp(1, 2);
    let stream_cfg = cpal::StreamConfig {
        channels,
        sample_rate,
        buffer_size: cpal::BufferSize::Default,
    };

    let ring: Arc<Mutex<VecDeque<f32>>> = Arc::new(Mutex::new(VecDeque::with_capacity(
        (sample_rate as usize) * (channels as usize) / 2,
    )));
    let max_ring_samples = ((sample_rate as usize) * (channels as usize) / 4).max(4096);

    let ring_cb = Arc::clone(&ring);
    let play_cb = Arc::clone(&playing_ref);
    let mute_cb = Arc::clone(&muted_ref);
    let gen_cb = Arc::clone(&gen_ref);

    let stream = match device.build_output_stream(
        stream_cfg,
        move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
            let active =
                gen_cb.load(Ordering::Relaxed) == my_gen && play_cb.load(Ordering::Relaxed);
            let muted = mute_cb.load(Ordering::Relaxed);
            if !active {
                data.fill(0.0);
                return;
            }
            if let Ok(mut q) = ring_cb.try_lock() {
                for slot in data.iter_mut() {
                    let s = q.pop_front().unwrap_or(0.0);
                    *slot = if muted { 0.0 } else { s };
                }
            } else {
                data.fill(0.0);
            }
        },
        |_err| {},
        None,
    ) {
        Ok(s) => s,
        Err(_) => return,
    };

    if stream.play().is_err() {
        return;
    }

    loop {
        if gen_ref.load(Ordering::SeqCst) != my_gen {
            break;
        }
        if !playing_ref.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(16));
            continue;
        }
        let buffered = ring.lock().map(|q| q.len()).unwrap_or(0);
        if buffered >= max_ring_samples {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        match reader.next_chunk() {
            Ok(Some(chunk)) => {
                if start_sec > 0.1 && chunk.pts_secs + 0.08 < start_sec {
                    continue;
                }
                let converted = resample_interleaved_f32(
                    &chunk.samples,
                    chunk.sample_rate,
                    chunk.channels,
                    sample_rate,
                    channels,
                );
                if let Ok(mut q) = ring.lock() {
                    q.extend(converted);
                }
            }
            Ok(None) | Err(_) => break,
        }
    }

    while gen_ref.load(Ordering::SeqCst) == my_gen {
        let rem = ring.lock().map(|q| q.len()).unwrap_or(0);
        if rem == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    drop(stream);
}

pub fn fmt_video_time(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m}:{s:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaled_even_dims_clamps_and_aligns_to_even() {
        assert_eq!(scaled_even_dims(1920, 1080, 1280), (1280, 720));
        assert_eq!(scaled_even_dims(2160, 3840, 1280), (720, 1280));
        assert_eq!(scaled_even_dims(641, 361, 1280), (640, 360));
        assert_eq!(scaled_even_dims(3, 5, 1280), (16, 16));
    }

    #[test]
    fn fmt_video_time_formats_minutes_and_seconds() {
        assert_eq!(fmt_video_time(0.0), "0:00");
        assert_eq!(fmt_video_time(-5.0), "0:00");
        assert_eq!(fmt_video_time(65.2), "1:05");
    }

    #[test]
    fn video_player_state_transitions_cleanly() {
        let mut vp = VideoPlayer::new();
        assert!(!vp.snapshot().loading);
        vp.set_loading(true);
        assert!(vp.snapshot().loading);
        vp.set_error("decode failed".into());
        let snap = vp.snapshot();
        assert!(!snap.loading);
        assert!(!snap.playing);
        assert_eq!(snap.error.as_deref(), Some("decode failed"));

        vp.toggle_mute();
        assert!(vp.snapshot().muted);
        vp.stop();
        assert!(vp.snapshot().error.is_none());
    }

    #[test]
    fn video_player_stop_queues_active_frame_for_gpu_drop() {
        let mut vp = VideoPlayer::new();
        let img = RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 0, 255]));
        let mut frames = SmallVec::<[Frame; 1]>::new();
        frames.push(Frame::new(img));
        let rimg = Arc::new(RenderImage::new(frames));
        {
            let mut st = vp.shared.lock().unwrap();
            st.frame = Some(rimg);
        }
        vp.stop();
        let stale = vp.take_stale_frames();
        assert_eq!(stale.len(), 1);
        assert!(vp.take_stale_frames().is_empty());
    }

    #[test]
    fn validate_local_video_path_rejects_playlists_schemes_and_unc() {
        assert!(validate_local_video_path(Path::new("https://example.com/a.mp4")).is_none());
        assert!(validate_local_video_path(Path::new("\\\\server\\share\\a.mp4")).is_none());
        assert!(validate_local_video_path(Path::new("-option.mp4")).is_none());

        let tmp = std::env::temp_dir().join(format!("zaly-vid-test-{}.mp4", std::process::id()));
        std::fs::write(&tmp, b"#EXTM3U\n#EXT-X-VERSION:3\n").unwrap();
        assert!(validate_local_video_path(&tmp).is_none());

        std::fs::write(&tmp, b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42").unwrap();
        assert!(validate_local_video_path(&tmp).is_some());
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn zero_frame_corrupt_managed_video_is_auto_purged_and_unmanaged_is_preserved() {
        let root =
            zaly_platform::process::create_private_temp_dir("zaly-vid-purge").expect("private dir");
        let files_dir = root.join("files");
        let thumbs_dir = root.join("thumbs");
        let ext_dir = root.join("external");
        std::fs::create_dir_all(&files_dir).unwrap();
        std::fs::create_dir_all(&thumbs_dir).unwrap();
        std::fs::create_dir_all(&ext_dir).unwrap();

        let corrupt_managed = files_dir.join("broken.mp4");
        let external_file = ext_dir.join("user.mp4");
        let garbage = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42broken_moov";
        std::fs::write(&corrupt_managed, garbage).unwrap();
        std::fs::write(&external_file, garbage).unwrap();

        let mut vp = VideoPlayer::new();
        vp.set_managed_cache_dirs(files_dir.clone(), thumbs_dir.clone());
        vp.open_file(corrupt_managed.clone(), 0.0);

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut final_err = None;
        while Instant::now() < deadline {
            if let Some(err) = vp.snapshot().error {
                final_err = Some(err);
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(final_err.is_some(), "expected decode error on corrupt mp4");
        assert!(
            !corrupt_managed.exists(),
            "corrupt managed cached video should be auto-purged"
        );
        assert!(!purge_corrupt_cached_video_if_managed(
            &external_file,
            &files_dir,
            &thumbs_dir
        ));
        assert!(external_file.exists());

        vp.stop();
        let _ = std::fs::remove_dir_all(&root);
    }
}
