//! Pure-Rust DSP speech noise suppressor for 16 kHz mono 20 ms (`320`-sample) frames.
//!
//! 100% safe Rust combining:
//! 1. First-order IIR DC / sub-80 Hz rumble high-pass filter.
//! 2. Isolated sample-level click/impulse transient suppression.
//! 3. 512-point radix-2 FFT overlap-add (`W = 320`, hop `H = 160`, exact-COLA sqrt-Hann)
//!    with 16-band perceptual noise floor estimation, hangover-aware VAD, and smoothed
//!    Wiener gain with a `-20 dB` (`0.10`) floor to avoid metallic speech artifacts.
//! 4. Lock-free `Arc<AtomicBool>` runtime bypass toggle.

use std::f32::consts::PI;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::FRAME_SAMPLES;

const FFT_LEN: usize = 512;
const WIN_LEN: usize = FRAME_SAMPLES; // 320
const HOP_LEN: usize = FRAME_SAMPLES / 2; // 160
const NUM_BINS: usize = FFT_LEN / 2 + 1; // 257
const NUM_BANDS: usize = 16;

/// -20 dB attenuation floor (`10^(-20/20) = 0.10`), within the `-18..-24 dB` target range
/// so stationary background noise is suppressed cleanly without metallic gating artifacts.
const GAIN_FLOOR: f32 = 0.10;
const GAIN_FLOOR_SPEECH: f32 = 0.14;
/// 80 Hz 1st-order high-pass coefficient at 16 kHz: `RC / (RC + dt) ≈ 0.9695`.
const HPF_ALPHA: f32 = 0.9695;
/// Hangover duration in 10 ms hops (~180 ms).
const VAD_HANGOVER_HOPS: u8 = 18;

/// Bin ranges (`[start, end)` inside `0..257`) partitioning `0..8000 Hz` into 16 perceptual bands.
const BAND_EDGES: [usize; NUM_BANDS + 1] = [
    1, 4, 7, 11, 16, 22, 30, 40, 52, 68, 88, 112, 140, 172, 208, 234, NUM_BINS,
];

#[derive(Clone, Copy)]
struct Complex {
    re: f32,
    im: f32,
}

impl Complex {
    const ZERO: Self = Self { re: 0.0, im: 0.0 };
}

fn fft_radix2(buf: &mut [Complex; FFT_LEN], inverse: bool) {
    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..FFT_LEN {
        let mut bit = FFT_LEN >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }

    let sign = if inverse { 1.0f32 } else { -1.0f32 };
    let mut len = 2usize;
    while len <= FFT_LEN {
        let half = len / 2;
        let angle = sign * (2.0 * PI / len as f32);
        let w_step = Complex {
            re: angle.cos(),
            im: angle.sin(),
        };
        let mut start = 0usize;
        while start < FFT_LEN {
            let mut w = Complex { re: 1.0, im: 0.0 };
            for k in 0..half {
                let a = buf[start + k];
                let b = buf[start + k + half];
                let tw = Complex {
                    re: b.re * w.re - b.im * w.im,
                    im: b.re * w.im + b.im * w.re,
                };
                buf[start + k] = Complex {
                    re: a.re + tw.re,
                    im: a.im + tw.im,
                };
                buf[start + k + half] = Complex {
                    re: a.re - tw.re,
                    im: a.im - tw.im,
                };
                w = Complex {
                    re: w.re * w_step.re - w.im * w_step.im,
                    im: w.re * w_step.im + w.im * w_step.re,
                };
            }
            start += len;
        }
        len <<= 1;
    }

    if inverse {
        let scale = 1.0 / FFT_LEN as f32;
        for c in buf.iter_mut() {
            c.re *= scale;
            c.im *= scale;
        }
    }
}

/// Pure-Rust real-time speech noise suppressor operating on 16 kHz mono 20 ms (`320`-sample) frames.
pub struct AudioDenoiser {
    enabled: Arc<AtomicBool>,
    was_enabled: bool,
    window: [f32; WIN_LEN],
    hpf_prev_in: f32,
    hpf_prev_out: f32,
    in_hist: [f32; HOP_LEN],
    ola_tail: [f32; HOP_LEN],
    band_power_smooth: [f32; NUM_BANDS],
    band_noise_floor: [f32; NUM_BANDS],
    band_gain: [f32; NUM_BANDS],
    bin_gain: [f32; NUM_BINS],
    vad_hangover: u8,
    warmup_hops: u16,
}

impl AudioDenoiser {
    pub fn new(enabled: Arc<AtomicBool>) -> Self {
        let mut window = [0.0f32; WIN_LEN];
        for (i, w) in window.iter_mut().enumerate() {
            *w = (PI * (i as f32 + 0.5) / WIN_LEN as f32).sin();
        }
        Self {
            was_enabled: enabled.load(Ordering::Relaxed),
            enabled,
            window,
            hpf_prev_in: 0.0,
            hpf_prev_out: 0.0,
            in_hist: [0.0; HOP_LEN],
            ola_tail: [0.0; HOP_LEN],
            band_power_smooth: [0.0; NUM_BANDS],
            band_noise_floor: [1e-4; NUM_BANDS],
            band_gain: [1.0; NUM_BANDS],
            bin_gain: [1.0; NUM_BINS],
            vad_hangover: 0,
            warmup_hops: 0,
        }
    }

    pub fn enabled_flag(&self) -> Arc<AtomicBool> {
        self.enabled.clone()
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }

    fn reset_state(&mut self) {
        self.hpf_prev_in = 0.0;
        self.hpf_prev_out = 0.0;
        self.in_hist.fill(0.0);
        self.ola_tail.fill(0.0);
        self.band_power_smooth.fill(0.0);
        self.band_noise_floor.fill(1e-4);
        self.band_gain.fill(1.0);
        self.bin_gain.fill(1.0);
        self.vad_hangover = 0;
        self.warmup_hops = 0;
    }

    /// Suppress stationary background noise and impulsive clicks in-place on a 320-sample
    /// 16 kHz mono frame. Returns immediately without modifying `pcm` when bypassed.
    pub fn process_frame(&mut self, pcm: &mut [i16]) {
        if pcm.len() != FRAME_SAMPLES {
            return;
        }
        let enabled = self.enabled.load(Ordering::Relaxed);
        if !enabled {
            self.was_enabled = false;
            return;
        }
        if !self.was_enabled {
            self.reset_state();
            self.was_enabled = true;
        }

        // Convert to normalized float + 80 Hz IIR high-pass filter.
        let mut hpf_buf = [0.0f32; FRAME_SAMPLES];
        for (i, &s) in pcm.iter().enumerate() {
            let x = s as f32 / 32768.0;
            let y = HPF_ALPHA * (self.hpf_prev_out + x - self.hpf_prev_in);
            self.hpf_prev_in = x;
            self.hpf_prev_out = y;
            hpf_buf[i] = y;
        }

        // Suppress isolated single-sample / narrow mechanical click impulses without
        // clipping multi-sample speech plosives.
        suppress_isolated_impulses(&mut hpf_buf);

        // Run two 160-sample (10 ms) overlap-add hops covering the 320-sample frame.
        let mut out_buf = [0.0f32; FRAME_SAMPLES];
        let mut block = [0.0f32; WIN_LEN];

        // Hop 0: [in_hist (160), hpf_buf[0..160]]
        block[..HOP_LEN].copy_from_slice(&self.in_hist);
        block[HOP_LEN..].copy_from_slice(&hpf_buf[..HOP_LEN]);
        let synth0 = self.process_hop(&block);
        for i in 0..HOP_LEN {
            out_buf[i] = self.ola_tail[i] + synth0[i];
        }
        self.ola_tail.copy_from_slice(&synth0[HOP_LEN..]);

        // Hop 1: [hpf_buf[0..160], hpf_buf[160..320]]
        block.copy_from_slice(&hpf_buf);
        let synth1 = self.process_hop(&block);
        for i in 0..HOP_LEN {
            out_buf[HOP_LEN + i] = self.ola_tail[i] + synth1[i];
        }
        self.ola_tail.copy_from_slice(&synth1[HOP_LEN..]);
        self.in_hist.copy_from_slice(&hpf_buf[HOP_LEN..]);

        for (dst, &val) in pcm.iter_mut().zip(out_buf.iter()) {
            *dst = (val.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        }
    }

    fn process_hop(&mut self, block: &[f32; WIN_LEN]) -> [f32; WIN_LEN] {
        let mut spec = [Complex::ZERO; FFT_LEN];
        for i in 0..WIN_LEN {
            spec[i].re = block[i] * self.window[i];
        }
        fft_radix2(&mut spec, false);

        // Compute power per perceptual sub-band.
        let mut band_pow = [0.0f32; NUM_BANDS];
        for b in 0..NUM_BANDS {
            let start = BAND_EDGES[b];
            let end = BAND_EDGES[b + 1];
            let mut sum = 0.0f32;
            for c in &spec[start..end] {
                sum += c.re * c.re + c.im * c.im;
            }
            let avg = sum / (end - start).max(1) as f32;
            band_pow[b] = avg;
            self.band_power_smooth[b] = 0.60 * self.band_power_smooth[b] + 0.40 * avg;
        }

        // Speech-band (approx. 250 Hz .. 3400 Hz -> bands 2..11) SNR check for hangover VAD.
        let mut speech_pow = 0.0f32;
        let mut speech_noise = 0.0f32;
        for b in 2..11 {
            speech_pow += self.band_power_smooth[b];
            speech_noise += self.band_noise_floor[b];
        }
        let speech_snr = speech_pow / speech_noise.max(1e-7);
        let speech_energy_above_floor = speech_pow > 1e-4 && speech_snr > 2.4;
        if speech_energy_above_floor {
            self.vad_hangover = VAD_HANGOVER_HOPS;
        } else {
            self.vad_hangover = self.vad_hangover.saturating_sub(1);
        }
        let vad_active = self.vad_hangover > 0;

        // Update noise floor estimate per band.
        for b in 0..NUM_BANDS {
            let s = self.band_power_smooth[b];
            let n = self.band_noise_floor[b];
            if self.warmup_hops < 6 {
                // Fast initial calibration during first ~60 ms.
                self.band_noise_floor[b] = if self.warmup_hops == 0 {
                    s.max(1e-7)
                } else {
                    0.70 * n + 0.30 * s
                };
            } else if s < n {
                // Track downward quickly whenever energy drops below current noise floor.
                self.band_noise_floor[b] = (0.82 * n + 0.18 * s).max(1e-8);
            } else if !vad_active {
                // Adapt upward gently during confirmed non-speech frames.
                self.band_noise_floor[b] = (0.98 * n + 0.02 * s).max(1e-8);
            } else {
                // Very slow upward drift during speech so sustained vocal harmonics aren't absorbed.
                self.band_noise_floor[b] = (0.9985 * n + 0.0015 * s).max(1e-8);
            }
        }
        self.warmup_hops = self.warmup_hops.saturating_add(1);

        // Wiener gain with over-subtraction + temporal smoothing + floor.
        let over_sub = if vad_active { 1.15 } else { 1.75 };
        let floor = if vad_active {
            GAIN_FLOOR_SPEECH
        } else {
            GAIN_FLOOR
        };
        for b in 0..NUM_BANDS {
            let s = self.band_power_smooth[b];
            let n = self.band_noise_floor[b].max(1e-8);
            let snr = ((s - over_sub * n).max(0.0)) / n;
            let target = (snr / (snr + 1.0)).clamp(floor, 1.0);
            let prev = self.band_gain[b];
            let alpha = if target > prev { 0.35 } else { 0.16 };
            self.band_gain[b] = prev + alpha * (target - prev);
        }

        // Smoothly interpolate band gains across FFT bins to avoid spectral step artifacts.
        self.bin_gain[0] = 0.0; // DC attenuated
        for b in 0..NUM_BANDS {
            let start = BAND_EDGES[b];
            let end = BAND_EDGES[b + 1];
            let g_cur = self.band_gain[b];
            let g_next = if b + 1 < NUM_BANDS {
                self.band_gain[b + 1]
            } else {
                g_cur
            };
            let span = (end - start).max(1) as f32;
            for (idx, k) in (start..end).enumerate() {
                let t = idx as f32 / span;
                self.bin_gain[k] = g_cur + (g_next - g_cur) * t;
            }
        }

        // Apply symmetric gain to real-FFT spectrum (bin 0..=256 and conjugate mirror 257..512).
        spec[0].re *= self.bin_gain[0];
        spec[0].im = 0.0;
        for k in 1..(FFT_LEN / 2) {
            let g = self.bin_gain[k];
            spec[k].re *= g;
            spec[k].im *= g;
            let mirror = FFT_LEN - k;
            spec[mirror].re *= g;
            spec[mirror].im *= g;
        }
        let nyq = FFT_LEN / 2;
        spec[nyq].re *= self.bin_gain[nyq];
        spec[nyq].im = 0.0;

        fft_radix2(&mut spec, true);

        let mut out = [0.0f32; WIN_LEN];
        for i in 0..WIN_LEN {
            out[i] = spec[i].re * self.window[i];
        }
        out
    }
}

fn suppress_isolated_impulses(samples: &mut [f32; FRAME_SAMPLES]) {
    if samples.len() < 5 {
        return;
    }
    let snapshot = *samples;
    for i in 2..(samples.len() - 2) {
        let local = (snapshot[i - 2].abs()
            + snapshot[i - 1].abs()
            + snapshot[i + 1].abs()
            + snapshot[i + 2].abs())
            * 0.25;
        let limit = (local * 5.5 + 0.025).min(0.95);
        if snapshot[i].abs() > limit {
            samples[i] = snapshot[i].signum() * limit;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{SAMPLE_RATE, frame_rms};

    #[test]
    fn bypass_preserves_samples_identically() {
        let flag = Arc::new(AtomicBool::new(false));
        let mut denoiser = AudioDenoiser::new(flag);
        let original: Vec<i16> = (0..FRAME_SAMPLES)
            .map(|i| ((i as f32 * 0.13).sin() * 9_000.0) as i16)
            .collect();
        let mut pcm = original.clone();
        denoiser.process_frame(&mut pcm);
        assert_eq!(pcm, original);
    }

    #[test]
    fn stationary_noise_is_attenuated_while_speech_energy_is_preserved() {
        let flag = Arc::new(AtomicBool::new(true));
        let mut denoiser = AudioDenoiser::new(flag);

        //Deterministic LCG pseudo-random broadband stationary noise (~1600 RMS).
        let mut seed = 0x9e37_79b9_u32;
        let mut next_noise = || -> i16 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let centered = ((seed >> 16) as i32) - 32_768;
            (centered / 14) as i16
        };

        let mut raw_noise_rms = 0u64;
        let mut out_noise_rms = 0u64;
        let noise_frames = 35usize;
        for f in 0..noise_frames {
            let mut frame: Vec<i16> = (0..FRAME_SAMPLES).map(|_| next_noise()).collect();
            let in_r = frame_rms(&frame) as u64;
            denoiser.process_frame(&mut frame);
            let out_r = frame_rms(&frame) as u64;
            if f >= 15 {
                raw_noise_rms += in_r;
                out_noise_rms += out_r;
            }
        }
        assert!(
            out_noise_rms * 3 <= raw_noise_rms,
            "expected >=10 dB stationary noise attenuation (raw={raw_noise_rms}, out={out_noise_rms})"
        );

        // Feed voiced speech-like harmonic burst (fundamental 180 Hz + harmonics) over the noise floor.
        let mut peak_speech_rms = 0u16;
        for f in 0..15 {
            let mut frame: Vec<i16> = (0..FRAME_SAMPLES)
                .map(|i| {
                    let t = (f * FRAME_SAMPLES + i) as f32 / SAMPLE_RATE as f32;
                    let voice = 12_000.0
                        * (0.65 * (2.0 * PI * 180.0 * t).sin()
                            + 0.35 * (2.0 * PI * 540.0 * t).sin()
                            + 0.20 * (2.0 * PI * 1080.0 * t).sin());
                    (voice as i32 + next_noise() as i32).clamp(-32767, 32767) as i16
                })
                .collect();
            denoiser.process_frame(&mut frame);
            peak_speech_rms = peak_speech_rms.max(frame_rms(&frame));
        }
        assert!(
            peak_speech_rms > 4_000,
            "voiced speech energy must be preserved cleanly (rms={peak_speech_rms})"
        );
    }

    #[test]
    fn isolated_click_impulse_is_damped() {
        let flag = Arc::new(AtomicBool::new(true));
        let mut denoiser = AudioDenoiser::new(flag);
        // Prime 6 quiet frames.
        for _ in 0..6 {
            let mut silence = [20i16; FRAME_SAMPLES];
            denoiser.process_frame(&mut silence);
        }
        let mut frame = [20i16; FRAME_SAMPLES];
        frame[120] = 30_000;
        denoiser.process_frame(&mut frame);
        let max_abs = frame.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        assert!(
            max_abs < 12_000,
            "isolated click spike must be strongly damped (max_abs={max_abs})"
        );
    }
}
