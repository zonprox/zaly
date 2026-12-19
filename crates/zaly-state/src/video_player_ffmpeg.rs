//! Optional external `ffprobe` / `ffmpeg` fallback for non-H.264 video containers
//! (e.g., HEVC, VP9, AV1, WebM, MKV) when the embedded MP4 H.264+AAC pipeline cannot decode a file.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use serde::Deserialize;
use smallvec::SmallVec;

use crate::video_player::{ChildSlot, VIDEO_CORRUPT_OR_EMPTY_ERR, VideoDecodeParams, VideoProbe};

const MAX_FFPROBE_BYTES: usize = 2 * 1024 * 1024;
const FFPROBE_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) fn kill_child_slots(slots: &Mutex<Vec<ChildSlot>>) {
    let drained = slots
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    for slot in drained {
        if let Ok(mut guard) = slot.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn resolve_media_bin(name: &str) -> PathBuf {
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
    PathBuf::from(name)
}

fn configure_hidden_command(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd;
}

/// Probe non-MP4 or non-H.264 video metadata via optional `ffprobe`.
pub(crate) fn probe_with_ffprobe(canonical: &Path) -> Option<VideoProbe> {
    let mut cmd = Command::new(resolve_media_bin("ffprobe"));
    configure_hidden_command(&mut cmd);
    cmd.args([
        "-v",
        "quiet",
        "-protocol_whitelist",
        "file",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        "-i",
    ])
    .arg(canonical)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());

    let mut child = cmd.spawn().ok()?;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout
            .take(MAX_FFPROBE_BYTES.saturating_add(1) as u64)
            .read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + FFPROBE_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let st = status?;
    let stdout_bytes = reader.join().ok()?;
    if !st.success() || stdout_bytes.len() > MAX_FFPROBE_BYTES {
        return None;
    }

    #[derive(Deserialize, Default)]
    struct FfprobeTags {
        rotate: Option<String>,
    }
    #[derive(Deserialize, Default)]
    struct FfprobeSideData {
        rotation: Option<i64>,
    }
    #[derive(Deserialize, Default)]
    struct FfprobeStream {
        codec_type: Option<String>,
        width: Option<u64>,
        height: Option<u64>,
        avg_frame_rate: Option<String>,
        r_frame_rate: Option<String>,
        duration: Option<String>,
        #[serde(default)]
        tags: FfprobeTags,
        #[serde(default)]
        side_data_list: Vec<FfprobeSideData>,
    }
    #[derive(Deserialize, Default)]
    struct FfprobeFormat {
        duration: Option<String>,
    }
    #[derive(Deserialize, Default)]
    struct FfprobeOutput {
        #[serde(default)]
        format: FfprobeFormat,
        #[serde(default)]
        streams: Vec<FfprobeStream>,
    }

    let v = serde_json::from_slice::<FfprobeOutput>(&stdout_bytes).ok()?;
    let mut probe = VideoProbe {
        has_audio: false,
        embedded_video: false,
        embedded_audio: false,
        ..VideoProbe::default()
    };

    if let Some(dur) = v
        .format
        .duration
        .as_deref()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|d| d.is_finite() && *d > 0.0)
    {
        probe.duration = dur;
    }

    let mut found_video = false;
    for st in &v.streams {
        let codec_type = st.codec_type.as_deref().unwrap_or("");
        if codec_type == "video" && !found_video {
            found_video = true;
            let mut w = st.width.unwrap_or(640) as u32;
            let mut h = st.height.unwrap_or(360) as u32;
            let rot = st
                .tags
                .rotate
                .as_deref()
                .and_then(|s| s.parse::<i32>().ok())
                .or_else(|| {
                    st.side_data_list
                        .iter()
                        .find_map(|sd| sd.rotation)
                        .map(|r| r as i32)
                })
                .unwrap_or(0);
            if rot.abs() % 180 == 90 {
                std::mem::swap(&mut w, &mut h);
            }
            if w > 0 && h > 0 {
                probe.width = w;
                probe.height = h;
            }
            if let Some(fps_str) = st.avg_frame_rate.as_deref().or(st.r_frame_rate.as_deref())
                && let Some((num, den)) = fps_str.split_once('/')
                && let (Ok(n), Ok(d)) = (num.parse::<f64>(), den.parse::<f64>())
                && d > 0.0
                && n > 0.0
            {
                let f = n / d;
                if f.is_finite() && (5.0..=120.0).contains(&f) {
                    probe.fps = f;
                }
            }
            if probe.duration <= 0.0
                && let Some(sdur) = st
                    .duration
                    .as_deref()
                    .and_then(|s| s.parse::<f64>().ok())
                    .filter(|d| d.is_finite() && *d > 0.0)
            {
                probe.duration = sdur;
            }
        } else if codec_type == "audio" {
            probe.has_audio = true;
        }
    }

    Some(probe)
}

pub(crate) fn run_video_decode_loop_with_spawn_err(
    params: VideoDecodeParams,
    spawn_err_code: &str,
) {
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

    let mut cmd = Command::new(resolve_media_bin("ffmpeg"));
    configure_hidden_command(&mut cmd);
    cmd.args(["-v", "error", "-nostdin", "-protocol_whitelist", "file"]);
    if start_sec > 0.05 {
        cmd.args(["-ss", &format!("{start_sec:.3}")]);
    }
    let vf = format!("scale={width}:{height}:flags=fast_bilinear,fps={fps:.3}");
    cmd.arg("-i")
        .arg(&path)
        .args([
            "-an", "-sn", "-dn", "-vf", &vf, "-pix_fmt", "bgra", "-f", "rawvideo", "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => {
            if spawn_err_code == VIDEO_CORRUPT_OR_EMPTY_ERR
                && let Some((ref files_dir, ref thumbs_dir)) = managed_cache_dirs
            {
                let _ = crate::video_player::purge_corrupt_cached_video_if_managed(
                    &path, files_dir, thumbs_dir,
                );
            }
            if gen_ref.load(Ordering::SeqCst) == my_gen {
                playing_ref.store(false, Ordering::SeqCst);
                if let Ok(mut s) = shared_ref.lock() {
                    s.loading = false;
                    s.error = Some(spawn_err_code.to_string());
                }
            }
            return;
        }
    };

    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return;
    };
    let child_slot: ChildSlot = Arc::new(Mutex::new(Some(child)));
    if gen_ref.load(Ordering::SeqCst) != my_gen {
        if let Ok(mut g) = child_slot.lock()
            && let Some(mut c) = g.take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
        return;
    }
    if let Ok(mut slots) = children_ref.lock() {
        slots.push(Arc::clone(&child_slot));
    }

    let frame_bytes = (width as usize) * (height as usize) * 4;
    let frame_period = Duration::from_secs_f64(1.0 / fps.max(1.0));
    let mut frame_idx: u64 = 0;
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

        let mut buf = vec![0u8; frame_bytes];
        if stdout.read_exact(&mut buf).is_err() {
            if gen_ref.load(Ordering::SeqCst) == my_gen {
                playing_ref.store(false, Ordering::SeqCst);
                if let Ok(mut s) = shared_ref.lock() {
                    s.loading = false;
                    if frame_idx == 0 {
                        if let Some((ref files_dir, ref thumbs_dir)) = managed_cache_dirs {
                            let _ = crate::video_player::purge_corrupt_cached_video_if_managed(
                                &path, files_dir, thumbs_dir,
                            );
                        }
                        s.error = Some(VIDEO_CORRUPT_OR_EMPTY_ERR.to_string());
                    } else {
                        s.ended = true;
                        if duration > 0.0 {
                            s.position = duration;
                        }
                    }
                }
            }
            break;
        }

        if frame_idx == 0 {
            playback_origin = Instant::now();
            paused_accum = Duration::ZERO;
        } else {
            let target = frame_period.mul_f64(frame_idx as f64);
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

        if let Some(rgba) = RgbaImage::from_raw(width, height, buf) {
            let mut frames = SmallVec::<[Frame; 1]>::new();
            frames.push(Frame::new(rgba));
            let render_img = Arc::new(RenderImage::new(frames));
            let pos = start_sec + (frame_idx as f64 / fps.max(1.0));
            if let Ok(mut s) = shared_ref.lock() {
                if let Some(prev) = s.frame.replace(render_img) {
                    s.stale_frames.push(prev);
                }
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

    if let Ok(mut g) = child_slot.lock()
        && let Some(mut c) = g.take()
    {
        let _ = c.kill();
        let _ = c.wait();
    }
}

pub(crate) fn run_audio_decode_loop(
    path: PathBuf,
    start_sec: f64,
    my_gen: u64,
    gen_ref: Arc<AtomicU64>,
    playing_ref: Arc<AtomicBool>,
    muted_ref: Arc<AtomicBool>,
    children_ref: Arc<Mutex<Vec<ChildSlot>>>,
) {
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

    let mut cmd = Command::new(resolve_media_bin("ffmpeg"));
    configure_hidden_command(&mut cmd);
    cmd.args(["-v", "error", "-nostdin", "-protocol_whitelist", "file"]);
    if start_sec > 0.05 {
        cmd.args(["-ss", &format!("{start_sec:.3}")]);
    }
    cmd.arg("-i")
        .arg(&path)
        .args([
            "-vn",
            "-sn",
            "-dn",
            "-f",
            "f32le",
            "-ac",
            &channels.to_string(),
            "-ar",
            &sample_rate.to_string(),
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let Ok(mut child) = cmd.spawn() else {
        return;
    };
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return;
    };
    let child_slot: ChildSlot = Arc::new(Mutex::new(Some(child)));
    if gen_ref.load(Ordering::SeqCst) != my_gen {
        if let Ok(mut g) = child_slot.lock()
            && let Some(mut c) = g.take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
        return;
    }
    if let Ok(mut slots) = children_ref.lock() {
        slots.push(Arc::clone(&child_slot));
    }

    let mut raw = [0u8; 4096];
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

        match stdout.read(&mut raw) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let usable = n - (n % 4);
                if usable == 0 {
                    continue;
                }
                if let Ok(mut q) = ring.lock() {
                    for chunk in raw[..usable].as_chunks::<4>().0 {
                        q.push_back(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
                    }
                }
            }
        }
    }

    while gen_ref.load(Ordering::SeqCst) == my_gen {
        let rem = ring.lock().map(|q| q.len()).unwrap_or(0);
        if rem == 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(16));
    }

    if let Ok(mut g) = child_slot.lock()
        && let Some(mut c) = g.take()
    {
        let _ = c.kill();
        let _ = c.wait();
    }
    drop(stream);
}
