//! 1-on-1 (`AudioEngine`) and group (`GroupAudioEngine`) 16 kHz mono Opus audio engines
//! with hot-swappable devices and optional PipeWire acoustic echo cancellation.

use std::collections::BTreeMap;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::codec::{OpusDecoder, OpusEncoder};
use super::devices::{
    EchoCancel, PlatformCapture, PlatformPlayback, effective_devices, kill_and_reap,
    normalize_pulse_device,
};
use super::mixer::{MultiStreamOpusMixer, SPEAKING_HOLD_TICKS, SPEAKING_RMS_THRESHOLD, frame_rms};
use super::{AudioError, FRAME_SAMPLES};

struct AudioControl {
    muted: Arc<AtomicBool>,
    speaker_off: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    input_dev: Arc<Mutex<String>>,
    output_dev: Arc<Mutex<String>>,
    pref_input: Arc<Mutex<String>>,
    pref_output: Arc<Mutex<String>>,
    ec: Arc<Mutex<Option<EchoCancel>>>,
    noise_suppression: bool,
    cap_reload: Arc<AtomicBool>,
    play_reload: Arc<AtomicBool>,
    capture: Arc<Mutex<Option<Child>>>,
    playback: Arc<Mutex<Option<Child>>>,
}

impl AudioControl {
    fn new(input: &str, output: &str) -> Self {
        let pref_input = normalize_pulse_device(input);
        let pref_output = normalize_pulse_device(output);
        let noise_suppression =
            zalo_domain::config::ZalyAppConfig::from_env().call_noise_suppression;
        let ec = Arc::new(Mutex::new(EchoCancel::start(
            &pref_input,
            &pref_output,
            noise_suppression,
        )));
        let (eff_input, eff_output) = effective_devices(
            &ec.lock().unwrap_or_else(|e| e.into_inner()),
            &pref_input,
            &pref_output,
        );
        Self {
            muted: Arc::new(AtomicBool::new(false)),
            speaker_off: Arc::new(AtomicBool::new(false)),
            stop: Arc::new(AtomicBool::new(false)),
            input_dev: Arc::new(Mutex::new(eff_input)),
            output_dev: Arc::new(Mutex::new(eff_output)),
            pref_input: Arc::new(Mutex::new(pref_input)),
            pref_output: Arc::new(Mutex::new(pref_output)),
            ec,
            noise_suppression,
            cap_reload: Arc::new(AtomicBool::new(false)),
            play_reload: Arc::new(AtomicBool::new(false)),
            capture: Arc::new(Mutex::new(None)),
            playback: Arc::new(Mutex::new(None)),
        }
    }

    fn reconfigure_echo_cancel(&self) {
        let mic = self
            .pref_input
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let speaker = self
            .pref_output
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let new_ec = EchoCancel::start(&mic, &speaker, self.noise_suppression);
        let (eff_in, eff_out) = effective_devices(&new_ec, &mic, &speaker);
        *self.ec.lock().unwrap_or_else(|e| e.into_inner()) = new_ec;
        *self.input_dev.lock().unwrap_or_else(|e| e.into_inner()) = eff_in;
        *self.output_dev.lock().unwrap_or_else(|e| e.into_inner()) = eff_out;
        self.cap_reload.store(true, Ordering::Relaxed);
        self.play_reload.store(true, Ordering::Relaxed);
        kill_and_reap(&self.capture);
    }

    fn set_input_device(&self, input: &str) {
        let next = normalize_pulse_device(input);
        {
            let mut guard = self.pref_input.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == next {
                return;
            }
            *guard = next;
        }
        self.reconfigure_echo_cancel();
    }

    fn set_output_device(&self, output: &str) {
        let next = normalize_pulse_device(output);
        {
            let mut guard = self.pref_output.lock().unwrap_or_else(|e| e.into_inner());
            if *guard == next {
                return;
            }
            *guard = next;
        }
        self.reconfigure_echo_cancel();
    }

    fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
        kill_and_reap(&self.capture);
        kill_and_reap(&self.playback);
        *self.ec.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// Mic + speaker audio engine (Opus 16 kHz mono 20 ms) with hot-swappable devices.
pub struct AudioEngine {
    /// Opus packet captured from mic (20 ms); retrieved via `take_captured()`.
    captured: Option<Receiver<Vec<u8>>>,
    /// Submit received `(extended seq, Opus packet)` for speaker playback.
    pub incoming: SyncSender<(u64, Vec<u8>)>,
    ctrl: AudioControl,
}

impl AudioEngine {
    pub fn start(input: &str, output: &str) -> Result<Self, AudioError> {
        let (tx, rx) = sync_channel::<Vec<u8>>(2);
        let (ptx, prx) = sync_channel::<(u64, Vec<u8>)>(64);
        let ctrl = AudioControl::new(input, output);

        spawn_1v1_capture(CaptureParams {
            stop: ctrl.stop.clone(),
            muted: ctrl.muted.clone(),
            store: ctrl.capture.clone(),
            input_dev: ctrl.input_dev.clone(),
            cap_reload: ctrl.cap_reload.clone(),
            tx,
        });

        spawn_1v1_playback(PlaybackParams {
            stop: ctrl.stop.clone(),
            speaker_off: ctrl.speaker_off.clone(),
            store: ctrl.playback.clone(),
            output_dev: ctrl.output_dev.clone(),
            play_reload: ctrl.play_reload.clone(),
            prx,
        });

        Ok(Self {
            captured: Some(rx),
            incoming: ptx,
            ctrl,
        })
    }

    pub fn set_muted(&self, on: bool) {
        self.ctrl.muted.store(on, Ordering::Relaxed);
    }

    pub fn set_speaker_off(&self, on: bool) {
        self.ctrl.speaker_off.store(on, Ordering::Relaxed);
    }

    pub fn set_input_device(&self, input: &str) {
        self.ctrl.set_input_device(input);
    }

    pub fn set_output_device(&self, output: &str) {
        self.ctrl.set_output_device(output);
    }

    pub fn muted_flag(&self) -> Arc<AtomicBool> {
        self.ctrl.muted.clone()
    }

    pub fn take_captured(&mut self) -> Option<Receiver<Vec<u8>>> {
        self.captured.take()
    }

    pub fn stop(&self) {
        self.ctrl.stop();
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

struct CaptureParams {
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    store: Arc<Mutex<Option<Child>>>,
    input_dev: Arc<Mutex<String>>,
    cap_reload: Arc<AtomicBool>,
    tx: SyncSender<Vec<u8>>,
}

struct PlaybackParams {
    stop: Arc<AtomicBool>,
    speaker_off: Arc<AtomicBool>,
    store: Arc<Mutex<Option<Child>>>,
    output_dev: Arc<Mutex<String>>,
    play_reload: Arc<AtomicBool>,
    prx: Receiver<(u64, Vec<u8>)>,
}

fn spawn_1v1_capture(params: CaptureParams) {
    thread::spawn(move || {
        let mut enc = match OpusEncoder::new() {
            Ok(e) => e,
            Err(_) => return,
        };
        let silence = [0i16; FRAME_SAMPLES];

        while !params.stop.load(Ordering::Relaxed) {
            params.cap_reload.store(false, Ordering::Relaxed);
            let dev = params
                .input_dev
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let Some(mut cap) = PlatformCapture::open(&dev, &params.store) else {
                thread::sleep(Duration::from_millis(200));
                continue;
            };

            let mut closed = false;
            while let Some(pcm) = cap.recv_pcm_frame(&params.stop, &params.cap_reload) {
                let pkt_res = if params.muted.load(Ordering::Relaxed) {
                    enc.encode(&silence)
                } else {
                    enc.encode(&pcm)
                };
                if let Ok(pkt) = pkt_res
                    && params.tx.send(pkt).is_err()
                {
                    closed = true;
                    break;
                }
            }
            drop(cap);
            if closed || params.stop.load(Ordering::Relaxed) {
                break;
            }
            if !params.cap_reload.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(120));
            }
        }
    });
}

fn spawn_1v1_playback(params: PlaybackParams) {
    thread::spawn(move || {
        let mut dec = match OpusDecoder::new() {
            Ok(d) => d,
            Err(_) => return,
        };
        let initial = params
            .output_dev
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut sink_opt = PlatformPlayback::open(&initial, false, &params.store);

        let mut buf: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        let mut next_seq: Option<u64> = None;
        let mut first_at: Option<Instant> = None;
        let mut underruns: u8 = 0;
        let mut pcm = [0i16; FRAME_SAMPLES];
        let tick = Duration::from_millis(20);
        let mut next_tick = Instant::now() + tick;
        let mut retry_backoff_ticks: u16 = 5; // 100ms -> 250ms -> 500ms -> 1000ms
        let mut sink_retry_ticks: u16 = if sink_opt.is_none() {
            retry_backoff_ticks
        } else {
            0
        };

        while !params.stop.load(Ordering::Relaxed) {
            let reload = params.play_reload.swap(false, Ordering::Relaxed);
            if reload || (sink_opt.is_none() && sink_retry_ticks == 0) {
                drop(sink_opt.take());
                let dev = params
                    .output_dev
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                sink_opt = PlatformPlayback::open(&dev, false, &params.store);
                if sink_opt.is_some() {
                    retry_backoff_ticks = 5;
                    sink_retry_ticks = 0;
                } else {
                    sink_retry_ticks = retry_backoff_ticks;
                    retry_backoff_ticks = (retry_backoff_ticks.saturating_mul(2)).min(50);
                }
            } else {
                sink_retry_ticks = sink_retry_ticks.saturating_sub(1);
            }

            while let Ok((seq, pkt)) = params.prx.try_recv() {
                if next_seq.is_some_and(|n| seq < n) {
                    continue;
                }
                if buf.len() > 100
                    && let Some(k) = buf.keys().next().copied()
                {
                    buf.remove(&k);
                }
                buf.insert(seq, pkt);
                if first_at.is_none() {
                    first_at = Some(Instant::now());
                }
            }

            if next_seq.is_none() && !buf.is_empty() {
                let ready = buf.len() >= 2
                    || first_at
                        .map(|t| t.elapsed() >= Duration::from_millis(80))
                        .unwrap_or(false);
                if ready {
                    next_seq = buf.keys().next().copied();
                    underruns = 0;
                }
            }

            let frame = pop_1v1_frame(
                &mut dec,
                &mut buf,
                &mut next_seq,
                &mut first_at,
                &mut underruns,
                &mut pcm,
            );

            if let Some(frame) = frame
                && !params.speaker_off.load(Ordering::Relaxed)
                && let Some(sink) = sink_opt.as_mut()
                && !sink.write_pcm_16k(&frame)
            {
                drop(sink_opt.take());
                sink_retry_ticks = retry_backoff_ticks;
                retry_backoff_ticks = (retry_backoff_ticks.saturating_mul(2)).min(50);
            }

            let now = Instant::now();
            if next_tick > now {
                thread::sleep(next_tick - now);
                next_tick += tick;
            } else {
                next_tick = now + tick;
            }
        }
        drop(sink_opt.take());
    });
}

fn pop_1v1_frame(
    dec: &mut OpusDecoder,
    buf: &mut BTreeMap<u64, Vec<u8>>,
    next_seq: &mut Option<u64>,
    first_at: &mut Option<Instant>,
    underruns: &mut u8,
    pcm: &mut [i16; FRAME_SAMPLES],
) -> Option<Vec<i16>> {
    let seq = (*next_seq)?;
    if let Some(pkt) = buf.remove(&seq) {
        *underruns = 0;
        let out = dec
            .decode(&pkt, pcm, false)
            .ok()
            .filter(|&n| n > 0)
            .map(|n| pcm[..n].to_vec());
        *next_seq = Some(seq + 1);
        return out;
    }
    let next_key = buf.range((seq + 1)..).next().map(|(k, _)| *k);
    match next_key {
        Some(k) if k.saturating_sub(seq) <= 5 => {
            let mut out = None;
            if k == seq + 1
                && let Some(pkt) = buf.get(&k)
                && let Ok(n) = dec.decode(pkt, pcm, true)
                && n > 0
            {
                out = Some(pcm[..n].to_vec());
            }
            if out.is_none()
                && let Ok(n) = dec.decode(&[], pcm, false)
                && n > 0
            {
                out = Some(pcm[..n].to_vec());
            }
            *underruns = underruns.saturating_add(1);
            *next_seq = Some(seq + 1);
            out
        }
        Some(k) => {
            *next_seq = Some(k);
            None
        }
        None => {
            if *underruns < 5 {
                let out = dec
                    .decode(&[], pcm, false)
                    .ok()
                    .filter(|&n| n > 0)
                    .map(|n| pcm[..n].to_vec());
                *underruns = underruns.saturating_add(1);
                *next_seq = Some(seq + 1);
                out
            } else {
                *next_seq = None;
                *first_at = None;
                *underruns = 0;
                None
            }
        }
    }
}

/// Group call audio engine: 20 ms Opus mic capture + multi-SSRC decode/mix + active speaker reporting.
pub struct GroupAudioEngine {
    captured: Option<Receiver<Vec<u8>>>,
    speaking: Option<Receiver<(u32, bool)>>,
    /// Instantaneous mic level 0.0..1.0 (peak/32768, updated at ~12 Hz); read via `take_level()`.
    level: Option<Receiver<f32>>,
    pub incoming: SyncSender<(u32, u64, Vec<u8>)>,
    ctrl: AudioControl,
}

struct GroupCaptureParams {
    local_ssrc: u32,
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    store: Arc<Mutex<Option<Child>>>,
    input_dev: Arc<Mutex<String>>,
    cap_reload: Arc<AtomicBool>,
    tx: SyncSender<Vec<u8>>,
    stx: SyncSender<(u32, bool)>,
    ltx: SyncSender<f32>,
}

struct GroupPlaybackParams {
    stop: Arc<AtomicBool>,
    speaker_off: Arc<AtomicBool>,
    store: Arc<Mutex<Option<Child>>>,
    output_dev: Arc<Mutex<String>>,
    play_reload: Arc<AtomicBool>,
    prx: Receiver<(u32, u64, Vec<u8>)>,
    stx: SyncSender<(u32, bool)>,
}

impl GroupAudioEngine {
    pub fn start(local_ssrc: u32, input: &str, output: &str) -> Result<Self, AudioError> {
        let (tx, rx) = sync_channel::<Vec<u8>>(4);
        let (ptx, prx) = sync_channel::<(u32, u64, Vec<u8>)>(64);
        let (stx, srx) = sync_channel::<(u32, bool)>(64);
        let (ltx, lrx) = sync_channel::<f32>(8);
        let ctrl = AudioControl::new(input, output);

        spawn_group_capture(GroupCaptureParams {
            local_ssrc,
            stop: ctrl.stop.clone(),
            muted: ctrl.muted.clone(),
            store: ctrl.capture.clone(),
            input_dev: ctrl.input_dev.clone(),
            cap_reload: ctrl.cap_reload.clone(),
            tx,
            stx: stx.clone(),
            ltx,
        });

        spawn_group_playback(GroupPlaybackParams {
            stop: ctrl.stop.clone(),
            speaker_off: ctrl.speaker_off.clone(),
            store: ctrl.playback.clone(),
            output_dev: ctrl.output_dev.clone(),
            play_reload: ctrl.play_reload.clone(),
            prx,
            stx,
        });

        Ok(Self {
            captured: Some(rx),
            speaking: Some(srx),
            level: Some(lrx),
            incoming: ptx,
            ctrl,
        })
    }

    pub fn set_muted(&self, on: bool) {
        self.ctrl.muted.store(on, Ordering::Relaxed);
    }

    pub fn set_speaker_off(&self, on: bool) {
        self.ctrl.speaker_off.store(on, Ordering::Relaxed);
    }

    pub fn set_input_device(&self, input: &str) {
        self.ctrl.set_input_device(input);
    }

    pub fn set_output_device(&self, output: &str) {
        self.ctrl.set_output_device(output);
    }

    pub fn muted_flag(&self) -> Arc<AtomicBool> {
        self.ctrl.muted.clone()
    }

    pub fn take_captured(&mut self) -> Option<Receiver<Vec<u8>>> {
        self.captured.take()
    }

    pub fn take_speaking(&mut self) -> Option<Receiver<(u32, bool)>> {
        self.speaking.take()
    }

    pub fn take_level(&mut self) -> Option<Receiver<f32>> {
        self.level.take()
    }

    pub fn stop(&self) {
        self.ctrl.stop();
    }
}

impl Drop for GroupAudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

fn spawn_group_capture(params: GroupCaptureParams) {
    thread::spawn(move || {
        let mut enc = match OpusEncoder::new() {
            Ok(e) => e,
            Err(_) => return,
        };
        let silence = [0i16; FRAME_SAMPLES];
        let mut local_hold: u8 = 0;
        let mut local_was_speaking = false;
        let mut frames: u32 = 0;

        while !params.stop.load(Ordering::Relaxed) {
            params.cap_reload.store(false, Ordering::Relaxed);
            let dev = params
                .input_dev
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let Some(mut cap) = PlatformCapture::open(&dev, &params.store) else {
                thread::sleep(Duration::from_millis(200));
                continue;
            };

            let mut closed = false;
            while let Some(pcm) = cap.recv_pcm_frame(&params.stop, &params.cap_reload) {
                let is_muted = params.muted.load(Ordering::Relaxed);
                let pkt_res = if is_muted {
                    local_hold = 0;
                    enc.encode(&silence)
                } else {
                    if frame_rms(&pcm) >= SPEAKING_RMS_THRESHOLD {
                        local_hold = SPEAKING_HOLD_TICKS;
                    } else {
                        local_hold = local_hold.saturating_sub(1);
                    }
                    enc.encode(&pcm)
                };
                if params.local_ssrc != 0 {
                    let now_sp = local_hold > 0;
                    if now_sp != local_was_speaking {
                        local_was_speaking = now_sp;
                        let _ = params.stx.try_send((params.local_ssrc, now_sp));
                    }
                }
                frames = frames.wrapping_add(1);
                if frames.is_multiple_of(4) {
                    let peak = pcm
                        .iter()
                        .map(|s| s.unsigned_abs() as u32)
                        .max()
                        .unwrap_or(0) as f32
                        / 32768.0;
                    let lvl = if is_muted { 0.0 } else { peak.min(1.0) };
                    let _ = params.ltx.try_send(lvl);
                }
                if let Ok(pkt) = pkt_res
                    && params.tx.send(pkt).is_err()
                {
                    closed = true;
                    break;
                }
            }
            drop(cap);
            if closed || params.stop.load(Ordering::Relaxed) {
                break;
            }
            if !params.cap_reload.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(120));
            }
        }
        if params.local_ssrc != 0 && local_was_speaking {
            let _ = params.stx.try_send((params.local_ssrc, false));
        }
    });
}

fn spawn_group_playback(params: GroupPlaybackParams) {
    thread::spawn(move || {
        let mut mixer = MultiStreamOpusMixer::new();
        let initial = params
            .output_dev
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mut sink_opt = PlatformPlayback::open(&initial, true, &params.store);
        let tick = Duration::from_millis(20);
        let mut next_tick = Instant::now() + tick;
        let mut retry_backoff_ticks: u16 = 5;
        let mut sink_retry_ticks: u16 = if sink_opt.is_none() {
            retry_backoff_ticks
        } else {
            0
        };

        while !params.stop.load(Ordering::Relaxed) {
            if params.play_reload.swap(false, Ordering::Relaxed)
                || (sink_opt.is_none() && sink_retry_ticks == 0)
            {
                drop(sink_opt.take());
                let dev = params
                    .output_dev
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                sink_opt = PlatformPlayback::open(&dev, true, &params.store);
                if sink_opt.is_some() {
                    retry_backoff_ticks = 5;
                    sink_retry_ticks = 0;
                } else {
                    sink_retry_ticks = retry_backoff_ticks;
                    retry_backoff_ticks = (retry_backoff_ticks.saturating_mul(2)).min(50);
                }
            } else {
                sink_retry_ticks = sink_retry_ticks.saturating_sub(1);
            }

            let mut disconnected = false;
            loop {
                match params.prx.try_recv() {
                    Ok((ssrc, seq, pkt)) => mixer.push_opus(ssrc, seq, &pkt),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }

            let (mixed_opt, deltas) = mixer.mix_tick();
            for delta in deltas {
                let _ = params.stx.try_send(delta);
            }
            if !params.speaker_off.load(Ordering::Relaxed)
                && let Some(sink) = sink_opt.as_mut()
            {
                let ok = match mixed_opt {
                    Some(mixed) => sink.write_pcm_16k(&mixed),
                    None => sink.write_silence_frame(),
                };
                if !ok {
                    drop(sink_opt.take());
                    sink_retry_ticks = 50;
                }
            }

            if disconnected {
                break;
            }
            let now = Instant::now();
            if next_tick > now {
                thread::sleep(next_tick - now);
                next_tick += tick;
            } else {
                next_tick = now + tick;
            }
        }
        drop(sink_opt.take());
    });
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn pactl_names(kind: &str) -> Vec<String> {
        let Ok(out) = std::process::Command::new("pactl")
            .args(["list", "short", kind])
            .output()
        else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| {
                line.split('\t')
                    .nth(1)
                    .or_else(|| line.split_whitespace().nth(1))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .collect()
    }

    #[test]
    #[ignore = "requires live PipeWire/PulseAudio (run: cargo test -p zalo-media audio_engine_uses_aec -- --ignored)"]
    fn audio_engine_uses_aec_nodes_when_available() {
        let eng = AudioEngine::start("default", "default").expect("audio engine");
        let input = eng.ctrl.input_dev.lock().unwrap().clone();
        let output = eng.ctrl.output_dev.lock().unwrap().clone();
        assert!(
            input.ends_with("_source"),
            "mic must capture via AEC node: {input}"
        );
        assert!(
            output.ends_with("_sink"),
            "speaker must play via AEC node: {output}"
        );
        eng.stop();
        let mut gone = false;
        for _ in 0..40 {
            if !pactl_names("sources").iter().any(|n| n == &input) {
                gone = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(gone, "AEC node remained after stop(): {input}");
    }
}
