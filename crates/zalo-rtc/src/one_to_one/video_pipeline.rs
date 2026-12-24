//! Real-time camera/screen video capture and low-latency H.264 decoding pipelines.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use zalo_domain::events::DomainEvent;
use zalo_domain::model::call::VideoEffectsConfig;
use zalo_media::decode::LiveVideoDecoder;
use zalo_media::video::{PresetBgLoader, VideoCapture, VideoError};
use zalo_protocol::voip::transport::MediaTransport;

use crate::devices;
use crate::frame_hub::FrameHub;
use crate::host::RtcHost;
use crate::one_to_one::assembler::{AuAssembler, au_has_key};

/// Encoded H.264 access unit `(annex_b, is_keyframe, timestamp_us)` for a group video sink.
pub type EncodedVideoPacket = (Vec<u8>, bool, Option<u64>);

/// Shared sender slot connecting local camera/screen capture to a group call media runner.
pub type VideoPacketSink = Arc<Mutex<Option<SyncSender<EncodedVideoPacket>>>>;

/// Parameters for [`start_screen_capture_to_with_preview`].
pub struct ScreenCapturePreviewParams {
    pub host: Arc<dyn RtcHost>,
    pub frames: Arc<FrameHub>,
    pub call_id: String,
    pub capture: VideoCapture,
    pub sink: VideoPacketSink,
    pub stop: Arc<AtomicBool>,
    pub screen_stop: Arc<AtomicBool>,
    pub fps: u32,
}

/// Parameters for [`start_capture_to_with_preview`].
pub struct CaptureToPreviewParams {
    pub host: Arc<dyn RtcHost>,
    pub frames: Arc<FrameHub>,
    pub call_id: String,
    pub sink: VideoPacketSink,
    pub stop: Arc<AtomicBool>,
    pub cam_stop: Arc<AtomicBool>,
    pub fps: u32,
    pub effects: Arc<Mutex<VideoEffectsConfig>>,
}

fn open_realtime_camera(
    host: &dyn RtcHost,
    device: &str,
    fps: u32,
    effects: Arc<Mutex<VideoEffectsConfig>>,
) -> Result<VideoCapture, VideoError> {
    let needs_pipeline = effects
        .lock()
        .map(|g| g.needs_pixel_pipeline())
        .unwrap_or(false);
    if needs_pipeline {
        let seg_model = Some(host.selfie_seg_model_path());
        let preset_loader: PresetBgLoader =
            Arc::new(|preset| zaly_assets::backgrounds::preset_bytes(preset.id()));
        VideoCapture::start_realtime_with_effects(
            device,
            640,
            480,
            fps,
            effects,
            seg_model,
            Some(preset_loader),
        )
    } else {
        VideoCapture::start_realtime(device, 640, 480, fps)
    }
}

/// Start camera and push low-latency H.264 to transport while offloading self-preview PiP decoding.
pub fn start_capture_with_preview(
    host: Arc<dyn RtcHost>,
    frames: Arc<FrameHub>,
    call_id: u64,
    transport: Arc<MediaTransport>,
    stop: Arc<AtomicBool>,
    fps: u32,
    effects: Arc<Mutex<VideoEffectsConfig>>,
) {
    std::thread::spawn(move || {
        let cfg = host.core_config();
        let device = devices::preferred_camera_device_with_config(host.data_dir(), &cfg);
        eprintln!("[call] opening low-latency color camera: {device} (640x480 @{fps}fps)");
        let capture = match open_realtime_camera(host.as_ref(), &device, fps, effects) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("[call] failed to open camera {device}: {e}");
                return;
            }
        };
        run_1v1_capture_loop(CaptureLoop1v1Params {
            host,
            frames,
            call_id,
            transport,
            stop,
            fps,
            capture,
            label: "camera",
        });
    });
}

/// Feed an already-open `VideoCapture` stream (1:1 screen sharing) into the same H.264/SRTP
/// pipeline + `1v1-local` self-preview PiP.
pub fn start_stream_with_preview(
    host: Arc<dyn RtcHost>,
    frames: Arc<FrameHub>,
    call_id: u64,
    transport: Arc<MediaTransport>,
    stop: Arc<AtomicBool>,
    fps: u32,
    capture: VideoCapture,
) {
    std::thread::spawn(move || {
        run_1v1_capture_loop(CaptureLoop1v1Params {
            host,
            frames,
            call_id,
            transport,
            stop,
            fps,
            capture,
            label: "screen",
        });
    });
}

struct CaptureLoop1v1Params {
    host: Arc<dyn RtcHost>,
    frames: Arc<FrameHub>,
    call_id: u64,
    transport: Arc<MediaTransport>,
    stop: Arc<AtomicBool>,
    fps: u32,
    capture: VideoCapture,
    label: &'static str,
}

fn run_1v1_capture_loop(params: CaptureLoop1v1Params) {
    let CaptureLoop1v1Params {
        host,
        frames,
        call_id,
        transport,
        stop,
        fps,
        capture,
        label,
    } = params;

    let (prev_tx, prev_rx) = sync_channel::<Vec<u8>>(2);
    let host_prev = host.clone();
    let frames_prev = frames.clone();
    let stop_prev = stop.clone();
    std::thread::spawn(move || {
        let mut preview_dec = LiveVideoDecoder::new(false).ok();
        let mut last_prev = Instant::now() - Duration::from_secs(1);
        while !stop_prev.load(Ordering::Relaxed) {
            match prev_rx.recv_timeout(Duration::from_millis(120)) {
                Ok(au) => {
                    if let Some(dec) = preview_dec.as_mut()
                        && let Some(df) = dec.decode_rgba_scaled(&au, 360)
                        && last_prev.elapsed() >= Duration::from_millis(40)
                        && let Some(seq) = frames_prev.store_decoded_rgba(
                            "1v1-local",
                            &df.rgba,
                            df.width,
                            df.height,
                            76,
                        )
                    {
                        last_prev = Instant::now();
                        host_prev.emit_event(DomainEvent::CallVideoFrame {
                            call_id,
                            slot: "1v1-local".to_string(),
                            seq,
                            width: df.width,
                            height: df.height,
                            is_local: true,
                        });
                    }
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        frames_prev.clear("1v1-local");
        host_prev.emit_event(DomainEvent::CallVideoFrame {
            call_id,
            slot: "1v1-local".to_string(),
            seq: 0,
            width: 0,
            height: 0,
            is_local: true,
        });
    });

    let t0 = Instant::now();
    let frame_step_us = 1_000_000u64 / fps.clamp(10, 30) as u64;
    let mut last_cap_us: Option<u64> = None;
    let mut key_sent = false;
    let mut tx_keys = 0u32;
    let mut asm = AuAssembler::default();
    while !stop.load(Ordering::Relaxed) {
        match capture.nals.recv_timeout(Duration::from_millis(120)) {
            Ok(nal) => {
                if let Some(au) = asm.push_nal(&nal) {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    let key = au_has_key(&au);
                    let _ = prev_tx.try_send(au.clone());
                    if !key && !key_sent {
                        continue;
                    }
                    let raw_us = t0.elapsed().as_micros() as u64;
                    let cap_us = smooth_capture_us(last_cap_us, raw_us, frame_step_us);
                    last_cap_us = Some(cap_us);
                    if let Err(e) = transport.send_video_annexb_at_us(&au, key, Some(cap_us)) {
                        eprintln!("[call] failed to send {label} video: {e}");
                        break;
                    }
                    if key {
                        key_sent = true;
                        tx_keys += 1;
                        if tx_keys <= 3 {
                            eprintln!(
                                "[call] sent 1:1 {label} keyframe #{tx_keys} len={}",
                                au.len()
                            );
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(prev_tx);
    capture.stop();
}

/// Start group camera (`grp-local` preview starting from `calling` state) and push Annex-B
/// into `GroupMediaRunner`'s channel as soon as `sink` is attached without reopening the camera.
pub fn start_capture_to_with_preview(params: CaptureToPreviewParams) {
    let CaptureToPreviewParams {
        host,
        frames,
        call_id,
        sink,
        stop,
        cam_stop,
        fps,
        effects,
    } = params;
    std::thread::spawn(move || {
        let cfg = host.core_config();
        let device = devices::preferred_camera_device_with_config(host.data_dir(), &cfg);
        eprintln!("[group] opening low-latency color camera: {device} (640x480 @{fps}fps)");
        let capture = match open_realtime_camera(host.as_ref(), &device, fps, effects) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("[group] failed to open camera {device}: {e}");
                return;
            }
        };
        let (prev_tx, prev_rx) = sync_channel::<Vec<u8>>(2);
        let host_prev = host.clone();
        let frames_prev = frames.clone();
        let cid_prev = call_id.clone();
        let stop_prev = stop.clone();
        let cam_stop_prev = cam_stop.clone();
        std::thread::spawn(move || {
            let mut preview_dec = LiveVideoDecoder::new(false).ok();
            let mut last_prev = Instant::now() - Duration::from_secs(1);
            while !stop_prev.load(Ordering::Relaxed) && !cam_stop_prev.load(Ordering::Relaxed) {
                match prev_rx.recv_timeout(Duration::from_millis(120)) {
                    Ok(au) => {
                        if let Some(dec) = preview_dec.as_mut()
                            && let Some(df) = dec.decode_rgba_scaled(&au, 420)
                            && last_prev.elapsed() >= Duration::from_millis(40)
                            && let Some(seq) = frames_prev.store_decoded_rgba(
                                "grp-local",
                                &df.rgba,
                                df.width,
                                df.height,
                                76,
                            )
                        {
                            last_prev = Instant::now();
                            host_prev.emit_event(DomainEvent::GroupCallVideoFrame {
                                call_id: cid_prev.clone(),
                                slot: "grp-local".to_string(),
                                seq,
                                width: df.width,
                                height: df.height,
                                is_local: true,
                            });
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            frames_prev.clear("grp-local");
            host_prev.emit_event(DomainEvent::GroupCallVideoFrame {
                call_id: cid_prev.clone(),
                slot: "grp-local".to_string(),
                seq: 0,
                width: 0,
                height: 0,
                is_local: true,
            });
        });

        let t0 = Instant::now();
        let frame_step_us = 1_000_000u64 / fps.clamp(12, 30) as u64;
        let mut last_cap_us: Option<u64> = None;
        let mut asm = AuAssembler::default();
        while !stop.load(Ordering::Relaxed) && !cam_stop.load(Ordering::Relaxed) {
            match capture.nals.recv_timeout(Duration::from_millis(120)) {
                Ok(nal) => {
                    if let Some(au) = asm.push_nal(&nal) {
                        if stop.load(Ordering::Relaxed) || cam_stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let raw_us = t0.elapsed().as_micros() as u64;
                        let cap_us = smooth_capture_us(last_cap_us, raw_us, frame_step_us);
                        last_cap_us = Some(cap_us);
                        let key = au_has_key(&au);
                        let _ = prev_tx.try_send(au.clone());
                        if let Ok(mut guard) = sink.lock()
                            && let Some(tx) = guard.as_ref()
                        {
                            match tx.try_send((au, key, Some(cap_us))) {
                                Ok(()) | Err(TrySendError::Full(_)) => {}
                                Err(TrySendError::Disconnected(_)) => {
                                    *guard = None;
                                }
                            }
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(prev_tx);
        capture.stop();
    });
}

/// Push H.264 Annex-B stream from screen-share `VideoCapture` into the group call's `video_sink`
/// with local preview in slot `"grp-local"`.
pub fn start_screen_capture_to_with_preview(params: ScreenCapturePreviewParams) {
    let ScreenCapturePreviewParams {
        host,
        frames,
        call_id,
        capture,
        sink,
        stop,
        screen_stop,
        fps,
    } = params;
    std::thread::spawn(move || {
        let (prev_tx, prev_rx) = sync_channel::<Vec<u8>>(2);
        let host_prev = host.clone();
        let frames_prev = frames.clone();
        let cid_prev = call_id.clone();
        let stop_prev = stop.clone();
        let scr_stop_prev = screen_stop.clone();
        std::thread::spawn(move || {
            let mut preview_dec = LiveVideoDecoder::new(false).ok();
            let mut last_prev = Instant::now() - Duration::from_secs(1);
            while !stop_prev.load(Ordering::Relaxed) && !scr_stop_prev.load(Ordering::Relaxed) {
                match prev_rx.recv_timeout(Duration::from_millis(120)) {
                    Ok(au) => {
                        if let Some(dec) = preview_dec.as_mut()
                            && let Some(df) = dec.decode_rgba_scaled(&au, 640)
                            && last_prev.elapsed() >= Duration::from_millis(60)
                            && let Some(seq) = frames_prev.store_decoded_rgba(
                                "grp-local",
                                &df.rgba,
                                df.width,
                                df.height,
                                78,
                            )
                        {
                            last_prev = Instant::now();
                            host_prev.emit_event(DomainEvent::GroupCallVideoFrame {
                                call_id: cid_prev.clone(),
                                slot: "grp-local".to_string(),
                                seq,
                                width: df.width,
                                height: df.height,
                                is_local: true,
                            });
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            frames_prev.clear("grp-local");
            host_prev.emit_event(DomainEvent::GroupCallVideoFrame {
                call_id: cid_prev.clone(),
                slot: "grp-local".to_string(),
                seq: 0,
                width: 0,
                height: 0,
                is_local: true,
            });
        });

        let t0 = Instant::now();
        let frame_step_us = 1_000_000u64 / fps.clamp(8, 30) as u64;
        let mut last_cap_us: Option<u64> = None;
        let mut asm = AuAssembler::default();
        while !stop.load(Ordering::Relaxed) && !screen_stop.load(Ordering::Relaxed) {
            match capture.nals.recv_timeout(Duration::from_millis(120)) {
                Ok(nal) => {
                    if let Some(au) = asm.push_nal(&nal) {
                        if stop.load(Ordering::Relaxed) || screen_stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let raw_us = t0.elapsed().as_micros() as u64;
                        let cap_us = smooth_capture_us(last_cap_us, raw_us, frame_step_us);
                        last_cap_us = Some(cap_us);
                        let key = au_has_key(&au);
                        let _ = prev_tx.try_send(au.clone());
                        if let Ok(mut guard) = sink.lock()
                            && let Some(tx) = guard.as_ref()
                        {
                            match tx.try_send((au, key, Some(cap_us))) {
                                Ok(()) | Err(TrySendError::Full(_)) => {}
                                Err(TrySendError::Disconnected(_)) => {
                                    *guard = None;
                                }
                            }
                        }
                    }
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        drop(prev_tx);
        capture.stop();
    });
}

/// Keep capture timestamp (µs) tracking webcam wall-clock `raw_us` while preventing
/// sub-15ms burst collisions in the `ffmpeg` read buffer.
pub(crate) fn smooth_capture_us(prev_us: Option<u64>, raw_us: u64, _frame_step_us: u64) -> u64 {
    const MIN_FRAME_GAP_US: u64 = 15_000;
    let Some(prev) = prev_us else {
        return raw_us;
    };
    let floor_us = prev.saturating_add(MIN_FRAME_GAP_US);
    if raw_us < floor_us { floor_us } else { raw_us }
}

/// Start 0-frame-delay H.264 decoder emitting `call-video` with actual `(width, height)`.
pub fn start_video_pipe(
    host: Arc<dyn RtcHost>,
    frames: Arc<FrameHub>,
    call_id: u64,
    stop: Arc<AtomicBool>,
) -> Option<SyncSender<(Vec<u8>, bool)>> {
    video_pipe_with_id(host, frames, call_id, None, stop)
}

/// Like [`start_video_pipe`], but emits `group-call-video` with `ssrc` + `(width, height)`.
pub fn start_video_pipe_ssrc(
    host: Arc<dyn RtcHost>,
    frames: Arc<FrameHub>,
    call_id: String,
    ssrc: u32,
    stop: Arc<AtomicBool>,
) -> Option<SyncSender<(Vec<u8>, bool)>> {
    let id: u64 = call_id.parse().unwrap_or(0);
    video_pipe_with_id(host, frames, id, Some((call_id, ssrc)), stop)
}

fn video_pipe_with_id(
    host: Arc<dyn RtcHost>,
    frames: Arc<FrameHub>,
    call_id: u64,
    extra: Option<(String, u32)>,
    stop: Arc<AtomicBool>,
) -> Option<SyncSender<(Vec<u8>, bool)>> {
    let mut dec = LiveVideoDecoder::new(false).ok()?;
    let (tx, rx) = sync_channel::<(Vec<u8>, bool)>(32);
    let max_dim: u32 = if extra.is_some() { 960 } else { 1920 };
    std::thread::spawn(move || {
        let mut last = Instant::now() - Duration::from_secs(1);
        let mut last_dims: Option<(u32, u32)> = None;
        while !stop.load(Ordering::Relaxed) {
            let Ok((annexb, hevc)) = rx.recv_timeout(Duration::from_millis(200)) else {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                continue;
            };
            if hevc {
                continue;
            }
            let Some(df) = dec.decode_rgba_scaled(&annexb, max_dim) else {
                continue;
            };
            let dims_changed = last_dims != Some((df.width, df.height));
            if !dims_changed && last.elapsed() < Duration::from_millis(33) {
                continue;
            }
            last = Instant::now();
            last_dims = Some((df.width, df.height));
            if let Some((cid, ssrc)) = &extra {
                let slot = format!("grp-{ssrc}");
                let Some(s) = frames.store_decoded_rgba(&slot, &df.rgba, df.width, df.height, 80)
                else {
                    continue;
                };
                host.emit_event(DomainEvent::GroupCallVideoFrame {
                    call_id: cid.clone(),
                    slot,
                    seq: s,
                    width: df.width,
                    height: df.height,
                    is_local: false,
                });
            } else {
                let Some(s) =
                    frames.store_decoded_rgba("1v1-peer", &df.rgba, df.width, df.height, 80)
                else {
                    continue;
                };
                host.emit_event(DomainEvent::CallVideoFrame {
                    call_id,
                    slot: "1v1-peer".to_string(),
                    seq: s,
                    width: df.width,
                    height: df.height,
                    is_local: false,
                });
            }
        }
    });
    Some(tx)
}
