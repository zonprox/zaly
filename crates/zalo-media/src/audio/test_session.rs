//! Pre-call speaker chime, 4-second mic record & A/B compare, and live loopback monitor.
//!
//! 100% safe Rust routing through [`PlatformPlayback`] and [`PlatformCapture`] so Linux
//! PulseAudio/PipeWire `pactl` device IDs work identically alongside Windows WASAPI and macOS
//! CoreAudio `cpal`. All playback feeds paced 20 ms (`320`-sample) ticks followed by a 250 ms
//! zero-padded tail and waits for complete buffer drain so short chimes are never truncated.

use std::f32::consts::PI;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use zalo_domain::model::call::AudioTestPhase;

use super::denoise::AudioDenoiser;
use super::devices::{PlatformCapture, PlatformPlayback, kill_and_reap, normalize_pulse_device};
use super::mixer::frame_rms;
use super::{AudioError, FRAME_SAMPLES, SAMPLE_RATE};

pub const RECORD_4S_FRAMES: usize = 200; // 4.0 s @ 20 ms
pub const TAIL_SILENCE_MS: u32 = 250;
pub const TAIL_SILENCE_FRAMES: usize = 13; // 260 ms >= 250 ms @ 20 ms
const RMS_EMIT_EVERY_FRAMES: usize = 3; // 60 ms => ~16.67 Hz

type LevelCallback = Arc<dyn Fn(u64, f32) + Send + Sync>;
type StateCallback = Arc<dyn Fn(u64, AudioTestPhase) + Send + Sync>;

#[derive(Clone)]
struct RecordedTestClip {
    original: Vec<[i16; FRAME_SAMPLES]>,
    denoised: Vec<[i16; FRAME_SAMPLES]>,
}

/// Synthesize a warm multi-note speaker test chime (~920 ms, 16 kHz mono) split into exact
/// 20 ms (`320`-sample) frames, followed by `TAIL_SILENCE_FRAMES` (260 ms) of zero-padded tail.
pub fn synthesize_speaker_test_chime_frames() -> Vec<[i16; FRAME_SAMPLES]> {
    // Two warm overlapping bell tones: C5 (523.25 Hz) + E5 (659.25 Hz) -> G5 (783.99 Hz).
    const CHIME_FRAMES: usize = 46; // 920 ms tone + decay
    let total_tone_samples = CHIME_FRAMES * FRAME_SAMPLES;
    let sr = SAMPLE_RATE as f32;
    let mut samples = vec![0i16; total_tone_samples];

    for (i, dst) in samples.iter_mut().enumerate() {
        let t = i as f32 / sr;
        // Note 1 (0.00s..): C5 fundamental + warm 2nd harmonic
        let env1 = if t < 0.015 {
            t / 0.015
        } else {
            (-(t - 0.015) * 4.2).exp()
        };
        let tone1 =
            env1 * (0.78 * (2.0 * PI * 523.25 * t).sin() + 0.16 * (2.0 * PI * 1046.50 * t).sin());

        // Note 2 (0.18s..): E5 + G5 warm harmonic swell
        let tone2 = if t >= 0.18 {
            let t2 = t - 0.18;
            let env2 = if t2 < 0.015 {
                t2 / 0.015
            } else {
                (-t2 * 4.0).exp()
            };
            env2 * (0.65 * (2.0 * PI * 659.25 * t2).sin()
                + 0.30 * (2.0 * PI * 783.99 * t2).sin()
                + 0.10 * (2.0 * PI * 1318.51 * t2).sin())
        } else {
            0.0
        };

        // Gentle fade-out over the last 60 ms to guarantee zero click into tail silence.
        let end_fade = ((total_tone_samples - 1 - i) as f32 / (0.06 * sr)).clamp(0.0, 1.0);
        let mixed = ((tone1 + tone2) * 0.36 * end_fade).clamp(-1.0, 1.0);
        *dst = (mixed * 32767.0).round() as i16;
    }

    let mut frames: Vec<[i16; FRAME_SAMPLES]> = samples.as_chunks::<FRAME_SAMPLES>().0.to_vec();
    append_tail_silence_frames(&mut frames);
    frames
}

/// Append at least `250 ms` (`TAIL_SILENCE_FRAMES` = 13 x 20 ms) of zero-padded tail frames.
pub fn append_tail_silence_frames(frames: &mut Vec<[i16; FRAME_SAMPLES]>) {
    frames.extend(std::iter::repeat_n(
        [0i16; FRAME_SAMPLES],
        TAIL_SILENCE_FRAMES,
    ));
}

#[inline]
pub fn normalized_meter_rms(pcm: &[i16]) -> f32 {
    let linear = frame_rms(pcm) as f32 / 32768.0;
    linear.sqrt().clamp(0.0, 1.0)
}

fn stream_paced_frames(
    output_dev: &str,
    frames: &[[i16; FRAME_SAMPLES]],
    stop: &AtomicBool,
    child_slot: &Arc<Mutex<Option<Child>>>,
    on_rms: Option<&dyn Fn(f32)>,
) -> Result<(), AudioError> {
    let norm = normalize_pulse_device(output_dev);
    let Some(mut sink) = PlatformPlayback::open(&norm, false, child_slot).or_else(|| {
        if norm != "default" {
            PlatformPlayback::open("default", false, child_slot)
        } else {
            None
        }
    }) else {
        return Err(AudioError::NoDevice);
    };

    let tick = Duration::from_millis(20);
    let mut next_tick = Instant::now() + tick;
    for (idx, frame) in frames.iter().enumerate() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if !sink.write_pcm_16k(frame) {
            break;
        }
        if let Some(cb) = on_rms
            && idx % RMS_EMIT_EVERY_FRAMES == 0
        {
            cb(normalized_meter_rms(frame));
        }
        let now = Instant::now();
        if next_tick > now {
            thread::sleep(next_tick - now);
            next_tick += tick;
        } else {
            next_tick = now + tick;
        }
    }

    if !stop.load(Ordering::Relaxed) {
        sink.finish_and_drain(Duration::from_millis(650));
    } else {
        drop(sink);
    }
    kill_and_reap(child_slot);
    Ok(())
}

/// Play a single speaker test chime synchronously on `output_dev` with paced 20 ms ticks,
/// 250 ms zero-padded tail, and complete playback drain.
pub fn play_speaker_test_chime(output_dev: &str) -> Result<(), AudioError> {
    let frames = synthesize_speaker_test_chime_frames();
    let stop = AtomicBool::new(false);
    let child_slot = Arc::new(Mutex::new(None));
    stream_paced_frames(output_dev, &frames, &stop, &child_slot, None)
}

/// Instance-owned pre-call audio test controller supporting speaker chime, 4s mic record &
/// A/B comparison, and real-time loopback monitor with live noise suppression toggling.
pub struct AudioTestSession {
    session_id: u64,
    on_level: LevelCallback,
    on_state: StateCallback,
    noise_suppression: Arc<AtomicBool>,
    op_seq: Arc<AtomicU64>,
    active_stop: Mutex<Option<Arc<AtomicBool>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    cap_child: Arc<Mutex<Option<Child>>>,
    play_child: Arc<Mutex<Option<Child>>>,
    recorded: Arc<Mutex<Option<RecordedTestClip>>>,
}

impl AudioTestSession {
    pub fn new(
        session_id: u64,
        noise_suppression: bool,
        on_level: impl Fn(u64, f32) + Send + Sync + 'static,
        on_state: impl Fn(u64, AudioTestPhase) + Send + Sync + 'static,
    ) -> Self {
        Self {
            session_id,
            on_level: Arc::new(on_level),
            on_state: Arc::new(on_state),
            noise_suppression: Arc::new(AtomicBool::new(noise_suppression)),
            op_seq: Arc::new(AtomicU64::new(0)),
            active_stop: Mutex::new(None),
            worker: Mutex::new(None),
            cap_child: Arc::new(Mutex::new(None)),
            play_child: Arc::new(Mutex::new(None)),
            recorded: Arc::new(Mutex::new(None)),
        }
    }

    pub fn session_id(&self) -> u64 {
        self.session_id
    }

    pub fn set_noise_suppression(&self, enabled: bool) {
        self.noise_suppression.store(enabled, Ordering::Relaxed);
    }

    pub fn has_recording(&self) -> bool {
        self.recorded.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    fn cancel_current_worker(&self) -> u64 {
        let seq = self.op_seq.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut guard) = self.active_stop.lock()
            && let Some(stop) = guard.take()
        {
            stop.store(true, Ordering::Relaxed);
        }
        kill_and_reap(&self.cap_child);
        kill_and_reap(&self.play_child);
        if let Ok(mut w) = self.worker.lock()
            && let Some(handle) = w.take()
        {
            let _ = handle.join();
        }
        seq
    }

    fn resting_phase(&self) -> AudioTestPhase {
        if self.has_recording() {
            AudioTestPhase::RecordedReady
        } else {
            AudioTestPhase::Idle
        }
    }

    /// Stop any active speaker test, recording, comparison playback, or loopback monitor.
    pub fn stop(&self) {
        let _ = self.cancel_current_worker();
        (self.on_level)(self.session_id, 0.0);
        (self.on_state)(self.session_id, self.resting_phase());
    }

    /// Play the speaker test chime asynchronously on `output_dev`.
    pub fn start_speaker_chime(&self, output_dev: &str) {
        let seq = self.cancel_current_worker();
        let stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut g) = self.active_stop.lock() {
            *g = Some(stop.clone());
        }
        let dev = output_dev.to_string();
        let sid = self.session_id;
        let on_level = self.on_level.clone();
        let on_state = self.on_state.clone();
        let op_seq = self.op_seq.clone();
        let play_child = self.play_child.clone();
        let recorded = self.recorded.clone();

        (on_state)(sid, AudioTestPhase::PlayingSpeaker);
        let handle = thread::spawn(move || {
            let frames = synthesize_speaker_test_chime_frames();
            let _ = stream_paced_frames(
                &dev,
                &frames,
                &stop,
                &play_child,
                Some(&|rms| (on_level)(sid, rms)),
            );
            if op_seq.load(Ordering::SeqCst) == seq && !stop.load(Ordering::Relaxed) {
                (on_level)(sid, 0.0);
                let rest = if recorded.lock().map(|g| g.is_some()).unwrap_or(false) {
                    AudioTestPhase::RecordedReady
                } else {
                    AudioTestPhase::Idle
                };
                (on_state)(sid, rest);
            }
        });
        if let Ok(mut w) = self.worker.lock() {
            *w = Some(handle);
        }
    }

    /// Record 4.0 s (`200` x 20 ms frames) from `input_dev`, producing both original and
    /// noise-suppressed clips for A/B comparison playback.
    pub fn start_record_4s(&self, input_dev: &str) {
        let seq = self.cancel_current_worker();
        let stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut g) = self.active_stop.lock() {
            *g = Some(stop.clone());
        }
        if let Ok(mut rec) = self.recorded.lock() {
            *rec = None;
        }
        let dev = normalize_pulse_device(input_dev);
        let sid = self.session_id;
        let on_level = self.on_level.clone();
        let on_state = self.on_state.clone();
        let op_seq = self.op_seq.clone();
        let cap_child = self.cap_child.clone();
        let recorded = self.recorded.clone();

        (on_state)(sid, AudioTestPhase::RecordingMic);
        let handle = thread::spawn(move || {
            let mut cap = match PlatformCapture::open(&dev, &cap_child).or_else(|| {
                if dev != "default" {
                    PlatformCapture::open("default", &cap_child)
                } else {
                    None
                }
            }) {
                Some(c) => c,
                None => {
                    if op_seq.load(Ordering::SeqCst) == seq {
                        (on_level)(sid, 0.0);
                        (on_state)(sid, AudioTestPhase::Idle);
                    }
                    return;
                }
            };

            let reload = AtomicBool::new(false);
            let mut denoiser = AudioDenoiser::new(Arc::new(AtomicBool::new(true)));
            let mut original = Vec::with_capacity(RECORD_4S_FRAMES);
            let mut denoised = Vec::with_capacity(RECORD_4S_FRAMES);

            while original.len() < RECORD_4S_FRAMES && !stop.load(Ordering::Relaxed) {
                let Some(pcm) = cap.recv_pcm_frame(&stop, &reload) else {
                    break;
                };
                if pcm.len() != FRAME_SAMPLES {
                    continue;
                }
                let mut orig_arr = [0i16; FRAME_SAMPLES];
                orig_arr.copy_from_slice(&pcm);
                let mut dn_arr = orig_arr;
                denoiser.process_frame(&mut dn_arr);

                if original.len() % RMS_EMIT_EVERY_FRAMES == 0 {
                    (on_level)(sid, normalized_meter_rms(&orig_arr));
                }
                original.push(orig_arr);
                denoised.push(dn_arr);
            }
            drop(cap);
            kill_and_reap(&cap_child);

            if op_seq.load(Ordering::SeqCst) == seq && !stop.load(Ordering::Relaxed) {
                (on_level)(sid, 0.0);
                if !original.is_empty() {
                    if let Ok(mut g) = recorded.lock() {
                        *g = Some(RecordedTestClip { original, denoised });
                    }
                    (on_state)(sid, AudioTestPhase::RecordedReady);
                } else {
                    (on_state)(sid, AudioTestPhase::Idle);
                }
            }
        });
        if let Ok(mut w) = self.worker.lock() {
            *w = Some(handle);
        }
    }

    /// Play back the previously recorded 4s clip (either original or denoised) on `output_dev`.
    pub fn play_recorded_compare(
        &self,
        denoised: bool,
        output_dev: &str,
    ) -> Result<(), AudioError> {
        let clip = self
            .recorded
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or_else(|| AudioError::Msg("no recorded test audio available".into()))?;
        let seq = self.cancel_current_worker();
        let stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut g) = self.active_stop.lock() {
            *g = Some(stop.clone());
        }
        let dev = output_dev.to_string();
        let sid = self.session_id;
        let on_level = self.on_level.clone();
        let on_state = self.on_state.clone();
        let op_seq = self.op_seq.clone();
        let play_child = self.play_child.clone();

        let phase = if denoised {
            AudioTestPhase::PlayingDenoised
        } else {
            AudioTestPhase::PlayingOriginal
        };
        (on_state)(sid, phase);

        let handle = thread::spawn(move || {
            let mut frames = if denoised {
                clip.denoised
            } else {
                clip.original
            };
            append_tail_silence_frames(&mut frames);
            let _ = stream_paced_frames(
                &dev,
                &frames,
                &stop,
                &play_child,
                Some(&|rms| (on_level)(sid, rms)),
            );
            if op_seq.load(Ordering::SeqCst) == seq && !stop.load(Ordering::Relaxed) {
                (on_level)(sid, 0.0);
                (on_state)(sid, AudioTestPhase::RecordedReady);
            }
        });
        if let Ok(mut w) = self.worker.lock() {
            *w = Some(handle);
        }
        Ok(())
    }

    /// Start real-time microphone -> denoiser -> speaker loopback monitoring with ~16 Hz RMS meter.
    pub fn start_loopback(&self, input_dev: &str, output_dev: &str, noise_suppression: bool) {
        let seq = self.cancel_current_worker();
        self.noise_suppression
            .store(noise_suppression, Ordering::Relaxed);
        let stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut g) = self.active_stop.lock() {
            *g = Some(stop.clone());
        }
        let in_dev = normalize_pulse_device(input_dev);
        let out_dev = normalize_pulse_device(output_dev);
        let sid = self.session_id;
        let on_level = self.on_level.clone();
        let on_state = self.on_state.clone();
        let op_seq = self.op_seq.clone();
        let ns_flag = self.noise_suppression.clone();
        let cap_child = self.cap_child.clone();
        let play_child = self.play_child.clone();
        let recorded = self.recorded.clone();

        (on_state)(sid, AudioTestPhase::Loopback);
        let handle = thread::spawn(move || {
            let mut cap = match PlatformCapture::open(&in_dev, &cap_child).or_else(|| {
                if in_dev != "default" {
                    PlatformCapture::open("default", &cap_child)
                } else {
                    None
                }
            }) {
                Some(c) => c,
                None => {
                    if op_seq.load(Ordering::SeqCst) == seq {
                        (on_level)(sid, 0.0);
                        (on_state)(sid, AudioTestPhase::Idle);
                    }
                    return;
                }
            };
            let mut sink_opt = PlatformPlayback::open(&out_dev, false, &play_child).or_else(|| {
                if out_dev != "default" {
                    PlatformPlayback::open("default", false, &play_child)
                } else {
                    None
                }
            });

            let reload = AtomicBool::new(false);
            let mut denoiser = AudioDenoiser::new(ns_flag);
            let mut frame_idx: u64 = 0;

            while !stop.load(Ordering::Relaxed) {
                let Some(mut pcm) = cap.recv_pcm_frame(&stop, &reload) else {
                    break;
                };
                denoiser.process_frame(&mut pcm);
                if frame_idx.is_multiple_of(RMS_EMIT_EVERY_FRAMES as u64) {
                    (on_level)(sid, normalized_meter_rms(&pcm));
                }
                frame_idx = frame_idx.wrapping_add(1);
                if let Some(sink) = sink_opt.as_mut()
                    && !sink.write_pcm_16k(&pcm)
                {
                    drop(sink_opt.take());
                }
            }
            drop(cap);
            drop(sink_opt.take());
            kill_and_reap(&cap_child);
            kill_and_reap(&play_child);

            if op_seq.load(Ordering::SeqCst) == seq && !stop.load(Ordering::Relaxed) {
                (on_level)(sid, 0.0);
                let rest = if recorded.lock().map(|g| g.is_some()).unwrap_or(false) {
                    AudioTestPhase::RecordedReady
                } else {
                    AudioTestPhase::Idle
                };
                (on_state)(sid, rest);
            }
        });
        if let Ok(mut w) = self.worker.lock() {
            *w = Some(handle);
        }
    }
}

impl Drop for AudioTestSession {
    fn drop(&mut self) {
        let _ = self.cancel_current_worker();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_chime_has_20ms_frames_and_250ms_zero_tail() {
        let frames = synthesize_speaker_test_chime_frames();
        assert!(frames.len() > TAIL_SILENCE_FRAMES + 20);
        // Active tone portion carries non-zero energy.
        let peak_rms = frames[..frames.len() - TAIL_SILENCE_FRAMES]
            .iter()
            .map(|f| frame_rms(f))
            .max()
            .unwrap_or(0);
        assert!(peak_rms > 2_000, "chime must be audible (rms={peak_rms})");

        // Final >= 250 ms tail consists strictly of zero-padded silence frames.
        let tail = &frames[frames.len() - TAIL_SILENCE_FRAMES..];
        assert_eq!(tail.len(), TAIL_SILENCE_FRAMES);
        assert!(tail.len() * 20 >= TAIL_SILENCE_MS as usize);
        for f in tail {
            assert_eq!(*f, [0i16; FRAME_SAMPLES]);
        }
    }

    #[test]
    fn normalized_meter_rms_bounds_and_monotonicity() {
        let silent = [0i16; FRAME_SAMPLES];
        let quiet = [300i16; FRAME_SAMPLES];
        let loud = [20_000i16; FRAME_SAMPLES];
        assert_eq!(normalized_meter_rms(&silent), 0.0);
        assert!(normalized_meter_rms(&quiet) > 0.0);
        assert!(normalized_meter_rms(&loud) > normalized_meter_rms(&quiet));
        assert!(normalized_meter_rms(&[i16::MAX; FRAME_SAMPLES]) <= 1.0);
    }

    #[test]
    fn audio_test_session_toggle_and_missing_recording_error() {
        let sess = AudioTestSession::new(42, true, |_, _| {}, |_, _| {});
        assert_eq!(sess.session_id(), 42);
        assert!(!sess.has_recording());
        assert!(sess.play_recorded_compare(false, "default").is_err());
        sess.set_noise_suppression(false);
        assert!(!sess.noise_suppression.load(Ordering::Relaxed));
        sess.stop();
    }
}
