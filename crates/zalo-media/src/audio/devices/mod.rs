//! Cross-platform audio device enumeration and platform capture/playback dispatch.

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "windows")]
pub mod windows;

use std::collections::VecDeque;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use zalo_domain::model::call::AudioDeviceLists;
use zalo_domain::ports::media::AudioDevicePort;

use super::AudioError;
use super::SAMPLE_RATE;
use super::codec::{StreamingDownsampler, StreamingUpsampler};

#[cfg(target_os = "linux")]
pub(crate) use linux::{EchoCancel, PlatformCapture, PlatformPlayback};
#[cfg(target_os = "macos")]
pub(crate) use macos::{EchoCancel, PlatformCapture, PlatformPlayback};
#[cfg(target_os = "windows")]
pub(crate) use windows::{EchoCancel, PlatformCapture, PlatformPlayback};

#[derive(Debug, Clone)]
pub struct DeviceInfo {
    pub name: String,
    pub is_input: bool,
    pub channels: u16,
    pub sample_rate: u32,
}

fn cfg_info(cfg: &cpal::SupportedStreamConfig, input: bool, name: String) -> DeviceInfo {
    DeviceInfo {
        name,
        is_input: input,
        channels: cfg.channels(),
        sample_rate: cfg.sample_rate(),
    }
}

fn dev_name(d: &cpal::Device, fallback: &str) -> String {
    d.description()
        .map(|desc| desc.name().to_string())
        .unwrap_or_else(|_| fallback.to_string())
}

/// Enumerate all input/output devices (prioritizing default devices first, deduplicated by name).
pub fn list_devices() -> Result<Vec<DeviceInfo>, AudioError> {
    let host = cpal::default_host();
    let mut out = Vec::new();
    let mut seen_in = std::collections::HashSet::<String>::new();
    let mut seen_out = std::collections::HashSet::<String>::new();

    if let Some(d) = host.default_input_device()
        && let Ok(cfg) = d.default_input_config()
    {
        let name = dev_name(&d, "input");
        seen_in.insert(name.clone());
        out.push(cfg_info(&cfg, true, name));
    }
    if let Ok(devs) = host.input_devices() {
        for d in devs {
            if let Ok(cfg) = d.default_input_config() {
                let name = dev_name(&d, "");
                if !name.is_empty() && seen_in.insert(name.clone()) {
                    out.push(cfg_info(&cfg, true, name));
                }
            }
        }
    }
    if let Some(d) = host.default_output_device()
        && let Ok(cfg) = d.default_output_config()
    {
        let name = dev_name(&d, "output");
        seen_out.insert(name.clone());
        out.push(cfg_info(&cfg, false, name));
    }
    if let Ok(devs) = host.output_devices() {
        for d in devs {
            if let Ok(cfg) = d.default_output_config() {
                let name = dev_name(&d, "");
                if !name.is_empty() && seen_out.insert(name.clone()) {
                    out.push(cfg_info(&cfg, false, name));
                }
            }
        }
    }
    if out.is_empty() {
        return Err(AudioError::NoDevice);
    }
    Ok(out)
}

/// List physical audio endpoints as `(inputs, outputs)` `(id, label)` pairs.
/// On Linux, filters virtual PulseAudio/PipeWire `.monitor` / `echo-cancel` nodes via `pactl`,
/// falling back to `list_devices()`.
pub fn list_audio_device_pairs() -> AudioDeviceLists {
    #[cfg(target_os = "linux")]
    let (mut inputs, mut outputs) = (
        linux::pactl_list_devices("sources"),
        linux::pactl_list_devices("sinks"),
    );
    #[cfg(not(target_os = "linux"))]
    let (mut inputs, mut outputs) = (Vec::new(), Vec::new());

    if inputs.is_empty()
        && outputs.is_empty()
        && let Ok(devs) = list_devices()
    {
        for d in devs {
            if d.is_input {
                inputs.push((d.name.clone(), d.name));
            } else {
                outputs.push((d.name.clone(), d.name));
            }
        }
    }
    (inputs, outputs)
}

/// `zalo_domain::ports::media::AudioDevicePort` implementation backed by `zalo-media`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ZaloAudioDevicePort;

impl AudioDevicePort for ZaloAudioDevicePort {
    fn list_audio_devices(&self) -> AudioDeviceLists {
        list_audio_device_pairs()
    }
}

pub(crate) fn normalize_pulse_device(dev: &str) -> String {
    let trimmed = dev.trim();
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn effective_devices(
    ec: &Option<EchoCancel>,
    mic: &str,
    speaker: &str,
) -> (String, String) {
    #[cfg(target_os = "linux")]
    {
        match ec {
            Some(ec) => (ec.source.clone(), ec.sink.clone()),
            None => (mic.to_string(), speaker.to_string()),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = ec;
        (mic.to_string(), speaker.to_string())
    }
}

pub(crate) fn kill_and_reap(slot: &Mutex<Option<Child>>) {
    if let Some(mut c) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

fn find_cpal_input_device(name: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    let trimmed = name.trim();
    if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("default") {
        let low = trimmed.to_ascii_lowercase();
        if let Ok(devs) = host.input_devices() {
            let mut sub_match: Option<cpal::Device> = None;
            for d in devs {
                let dn = dev_name(&d, "");
                if dn.eq_ignore_ascii_case(trimmed) {
                    return Some(d);
                }
                if sub_match.is_none() && dn.to_ascii_lowercase().contains(&low) {
                    sub_match = Some(d);
                }
            }
            if sub_match.is_some() {
                return sub_match;
            }
        }
    }
    host.default_input_device()
}

fn find_cpal_output_device(name: &str) -> Option<cpal::Device> {
    let host = cpal::default_host();
    let trimmed = name.trim();
    if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("default") {
        let low = trimmed.to_ascii_lowercase();
        if let Ok(devs) = host.output_devices() {
            let mut sub_match: Option<cpal::Device> = None;
            for d in devs {
                let dn = dev_name(&d, "");
                if dn.eq_ignore_ascii_case(trimmed) {
                    return Some(d);
                }
                if sub_match.is_none() && dn.to_ascii_lowercase().contains(&low) {
                    sub_match = Some(d);
                }
            }
            if sub_match.is_some() {
                return sub_match;
            }
        }
    }
    host.default_output_device()
}

fn is_supported_pcm_format(fmt: SampleFormat) -> bool {
    matches!(
        fmt,
        SampleFormat::F32
            | SampleFormat::F64
            | SampleFormat::I8
            | SampleFormat::I16
            | SampleFormat::I24
            | SampleFormat::I32
            | SampleFormat::U8
            | SampleFormat::U16
            | SampleFormat::U24
            | SampleFormat::U32
    )
}

fn pick_input_config(device: &cpal::Device) -> Option<cpal::SupportedStreamConfig> {
    if let Ok(def) = device.default_input_config()
        && is_supported_pcm_format(def.sample_format())
    {
        return Some(def);
    }
    device
        .supported_input_configs()
        .ok()?
        .filter(|r| is_supported_pcm_format(r.sample_format()))
        .max_by_key(|r| {
            let fmt_rank = match r.sample_format() {
                SampleFormat::F32 => 4,
                SampleFormat::I16 => 3,
                SampleFormat::I32 | SampleFormat::I24 => 2,
                _ => 1,
            };
            (fmt_rank, r.max_sample_rate())
        })
        .map(|r| {
            let target = SAMPLE_RATE.clamp(r.min_sample_rate(), r.max_sample_rate());
            r.with_sample_rate(target)
        })
}

fn pick_output_config(device: &cpal::Device) -> Option<cpal::SupportedStreamConfig> {
    if let Ok(def) = device.default_output_config()
        && is_supported_pcm_format(def.sample_format())
    {
        return Some(def);
    }
    device
        .supported_output_configs()
        .ok()?
        .filter(|r| is_supported_pcm_format(r.sample_format()))
        .max_by_key(|r| {
            let fmt_rank = match r.sample_format() {
                SampleFormat::F32 => 4,
                SampleFormat::I16 => 3,
                SampleFormat::I32 | SampleFormat::I24 => 2,
                _ => 1,
            };
            (fmt_rank, r.max_sample_rate())
        })
        .map(|r| {
            let target = 48_000u32.clamp(r.min_sample_rate(), r.max_sample_rate());
            r.with_sample_rate(target)
        })
}

fn build_input_for_format<T>(
    device: &cpal::Device,
    stream_cfg: cpal::StreamConfig,
    channels: usize,
    mut ds: StreamingDownsampler,
    tx: SyncSender<Vec<i16>>,
    alive_err: Arc<AtomicBool>,
) -> Option<cpal::Stream>
where
    T: SizedSample + Sample,
    f32: FromSample<T>,
{
    let mut mono = Vec::with_capacity(2048);
    device
        .build_input_stream(
            stream_cfg,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                mono.clear();
                for frame in data.chunks(channels) {
                    let sum: f32 = frame.iter().map(|&s| s.to_sample::<f32>()).sum();
                    mono.push(sum / frame.len().max(1) as f32);
                }
                ds.push_mono_f32(&mono, |f| {
                    let _ = tx.try_send(f);
                });
            },
            move |err: cpal::Error| {
                tracing::warn!(error = %err, "cpal input stream error; scheduling recovery");
                alive_err.store(false, Ordering::Relaxed);
            },
            None,
        )
        .ok()
}

fn build_output_for_format<T>(
    device: &cpal::Device,
    stream_cfg: cpal::StreamConfig,
    channels: usize,
    ring_cb: Arc<Mutex<VecDeque<f32>>>,
    alive_err: Arc<AtomicBool>,
) -> Option<cpal::Stream>
where
    T: SizedSample + Sample + FromSample<f32>,
{
    device
        .build_output_stream(
            stream_cfg,
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                if let Ok(mut q) = ring_cb.try_lock() {
                    for frame in data.chunks_mut(channels) {
                        let sample = q.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0);
                        frame.fill(T::from_sample(sample));
                    }
                } else {
                    data.fill(T::EQUILIBRIUM);
                }
            },
            move |err: cpal::Error| {
                tracing::warn!(error = %err, "cpal output stream error; scheduling recovery");
                alive_err.store(false, Ordering::Relaxed);
            },
            None,
        )
        .ok()
}

pub(crate) struct CpalCapture {
    _stream: cpal::Stream,
    rx: Receiver<Vec<i16>>,
    alive: Arc<AtomicBool>,
}

impl CpalCapture {
    fn open_device(device: &cpal::Device) -> Option<Self> {
        let def_cfg = pick_input_config(device)?;
        let src_rate = def_cfg.sample_rate().max(8_000);
        let channels = (def_cfg.channels() as usize).max(1);
        let fmt = def_cfg.sample_format();
        let stream_cfg: cpal::StreamConfig = def_cfg.into();

        let (tx, rx) = sync_channel::<Vec<i16>>(16);
        let alive = Arc::new(AtomicBool::new(true));
        let alive_err = alive.clone();
        let ds = StreamingDownsampler::new(src_rate, SAMPLE_RATE);

        let stream = match fmt {
            SampleFormat::F32 => {
                build_input_for_format::<f32>(device, stream_cfg, channels, ds, tx, alive_err)?
            }
            SampleFormat::F64 => {
                build_input_for_format::<f64>(device, stream_cfg, channels, ds, tx, alive_err)?
            }
            SampleFormat::I8 => {
                build_input_for_format::<i8>(device, stream_cfg, channels, ds, tx, alive_err)?
            }
            SampleFormat::I16 => {
                build_input_for_format::<i16>(device, stream_cfg, channels, ds, tx, alive_err)?
            }
            SampleFormat::I24 => build_input_for_format::<cpal::I24>(
                device, stream_cfg, channels, ds, tx, alive_err,
            )?,
            SampleFormat::I32 => {
                build_input_for_format::<i32>(device, stream_cfg, channels, ds, tx, alive_err)?
            }
            SampleFormat::U8 => {
                build_input_for_format::<u8>(device, stream_cfg, channels, ds, tx, alive_err)?
            }
            SampleFormat::U16 => {
                build_input_for_format::<u16>(device, stream_cfg, channels, ds, tx, alive_err)?
            }
            SampleFormat::U24 => build_input_for_format::<cpal::U24>(
                device, stream_cfg, channels, ds, tx, alive_err,
            )?,
            SampleFormat::U32 => {
                build_input_for_format::<u32>(device, stream_cfg, channels, ds, tx, alive_err)?
            }
            _ => return None,
        };
        stream.play().ok()?;
        Some(Self {
            _stream: stream,
            rx,
            alive,
        })
    }

    pub(crate) fn open(dev_name_hint: &str) -> Option<Self> {
        if let Some(dev) = find_cpal_input_device(dev_name_hint)
            && let Some(cap) = Self::open_device(&dev)
        {
            return Some(cap);
        }
        if !dev_name_hint.trim().is_empty()
            && !dev_name_hint.eq_ignore_ascii_case("default")
            && let Some(def) = cpal::default_host().default_input_device()
        {
            return Self::open_device(&def);
        }
        None
    }

    pub(crate) fn recv_frame(&self, stop: &AtomicBool, reload: &AtomicBool) -> Option<Vec<i16>> {
        while !stop.load(Ordering::Relaxed)
            && !reload.load(Ordering::Relaxed)
            && self.alive.load(Ordering::Relaxed)
        {
            match self.rx.recv_timeout(Duration::from_millis(40)) {
                Ok(frame) => return Some(frame),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
        None
    }
}

pub(crate) struct CpalPlayback {
    _stream: cpal::Stream,
    ring: Arc<Mutex<VecDeque<f32>>>,
    upsampler: Mutex<StreamingUpsampler>,
    max_ring_samples: usize,
    alive: Arc<AtomicBool>,
}

impl CpalPlayback {
    fn open_device(device: &cpal::Device) -> Option<Self> {
        let def_cfg = pick_output_config(device)?;
        let dst_rate = def_cfg.sample_rate().max(8_000);
        let channels = (def_cfg.channels() as usize).max(1);
        let fmt = def_cfg.sample_format();
        let stream_cfg: cpal::StreamConfig = def_cfg.into();

        // Cap buffer at ~240 ms mono at device sample rate to keep latency low.
        let max_ring_samples = ((dst_rate as usize) * 240 / 1000).max(2048);
        let ring: Arc<Mutex<VecDeque<f32>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(max_ring_samples)));
        let alive = Arc::new(AtomicBool::new(true));
        let alive_err = alive.clone();
        let ring_cb = ring.clone();

        let stream = match fmt {
            SampleFormat::F32 => {
                build_output_for_format::<f32>(device, stream_cfg, channels, ring_cb, alive_err)?
            }
            SampleFormat::F64 => {
                build_output_for_format::<f64>(device, stream_cfg, channels, ring_cb, alive_err)?
            }
            SampleFormat::I8 => {
                build_output_for_format::<i8>(device, stream_cfg, channels, ring_cb, alive_err)?
            }
            SampleFormat::I16 => {
                build_output_for_format::<i16>(device, stream_cfg, channels, ring_cb, alive_err)?
            }
            SampleFormat::I24 => build_output_for_format::<cpal::I24>(
                device, stream_cfg, channels, ring_cb, alive_err,
            )?,
            SampleFormat::I32 => {
                build_output_for_format::<i32>(device, stream_cfg, channels, ring_cb, alive_err)?
            }
            SampleFormat::U8 => {
                build_output_for_format::<u8>(device, stream_cfg, channels, ring_cb, alive_err)?
            }
            SampleFormat::U16 => {
                build_output_for_format::<u16>(device, stream_cfg, channels, ring_cb, alive_err)?
            }
            SampleFormat::U24 => build_output_for_format::<cpal::U24>(
                device, stream_cfg, channels, ring_cb, alive_err,
            )?,
            SampleFormat::U32 => {
                build_output_for_format::<u32>(device, stream_cfg, channels, ring_cb, alive_err)?
            }
            _ => return None,
        };
        stream.play().ok()?;
        Some(Self {
            _stream: stream,
            ring,
            upsampler: Mutex::new(StreamingUpsampler::new(SAMPLE_RATE, dst_rate)),
            max_ring_samples,
            alive,
        })
    }

    pub(crate) fn open(dev_name_hint: &str) -> Option<Self> {
        if let Some(dev) = find_cpal_output_device(dev_name_hint)
            && let Some(pb) = Self::open_device(&dev)
        {
            return Some(pb);
        }
        if !dev_name_hint.trim().is_empty()
            && !dev_name_hint.eq_ignore_ascii_case("default")
            && let Some(def) = cpal::default_host().default_output_device()
        {
            return Self::open_device(&def);
        }
        None
    }

    pub(crate) fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub(crate) fn write_pcm_16k(&self, pcm: &[i16]) -> bool {
        if !self.alive.load(Ordering::Relaxed) {
            return false;
        }
        if pcm.is_empty() {
            return true;
        }
        let Ok(mut up) = self.upsampler.lock() else {
            return false;
        };
        let out = up.push_pcm_i16(pcm);
        drop(up);
        if let Ok(mut q) = self.ring.lock() {
            while q.len().saturating_add(out.len()) > self.max_ring_samples {
                if q.pop_front().is_none() {
                    break;
                }
            }
            q.extend(out);
            true
        } else {
            false
        }
    }

    pub(crate) fn wait_drain(&self, max_wait: Duration) {
        let deadline = std::time::Instant::now() + max_wait;
        while self.is_alive() && std::time::Instant::now() < deadline {
            let empty = self.ring.lock().map(|q| q.is_empty()).unwrap_or(true);
            if empty {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
