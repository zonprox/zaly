//! Opus 16 kHz mono encoder/decoder and PCM resampling helpers.

use std::collections::VecDeque;

use super::{AudioError, FRAME_SAMPLES, MAX_PACKET, SAMPLE_RATE};

pub struct OpusEncoder {
    enc: opus::Encoder,
}

impl OpusEncoder {
    pub fn new() -> Result<Self, AudioError> {
        let mut enc =
            opus::Encoder::new(SAMPLE_RATE, opus::Channels::Mono, opus::Application::Voip)?;
        // 16 kbps, sufficient for voice; tunable later.
        let _ = enc.set_bitrate(opus::Bitrate::Bits(16_000));
        // In-band FEC for the next packet (reduces voice dropouts on lossy networks);
        // 10% is the standard redundancy target for voice.
        let _ = enc.set_inband_fec(true);
        let _ = enc.set_packet_loss_perc(10);
        Ok(Self { enc })
    }

    /// 16-bit mono PCM, exactly 320 samples (20 ms).
    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>, AudioError> {
        if pcm.len() != FRAME_SAMPLES {
            return Err(AudioError::Msg(format!(
                "opus frame requires {FRAME_SAMPLES} samples, got {}",
                pcm.len()
            )));
        }
        let mut out = vec![0u8; MAX_PACKET];
        let n = self.enc.encode(pcm, &mut out)?;
        out.truncate(n);
        Ok(out)
    }
}

pub struct OpusDecoder {
    dec: opus::Decoder,
    buf: Vec<i16>,
}

impl OpusDecoder {
    pub fn new() -> Result<Self, AudioError> {
        Ok(Self {
            dec: opus::Decoder::new(SAMPLE_RATE, opus::Channels::Mono)?,
            buf: vec![0i16; FRAME_SAMPLES * 6], // max 120 ms
        })
    }

    /// Returns the number of decoded PCM samples.
    pub fn decode(
        &mut self,
        packet: &[u8],
        out: &mut [i16],
        fec: bool,
    ) -> Result<usize, AudioError> {
        let n = self.dec.decode(packet, out, fec)?;
        Ok(n)
    }

    pub fn decode_vec(&mut self, packet: &[u8]) -> Result<Vec<i16>, AudioError> {
        let n = self.dec.decode(packet, &mut self.buf, false)?;
        Ok(self.buf[..n].to_vec())
    }
}

/// Simple linear resampler for mono f32 between two sample rates.
pub fn resample_linear(input: &[f32], from: u32, to: u32) -> Vec<f32> {
    if from == to || input.is_empty() {
        return input.to_vec();
    }
    let ratio = from as f64 / to as f64;
    let out_len = ((input.len() as f64) / ratio).round() as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize;
        let frac = (pos - idx as f64) as f32;
        let a = input.get(idx).copied().unwrap_or(0.0);
        let b = input.get(idx + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
    out
}

/// Second-order Direct Form II transposed biquad low-pass section for anti-aliasing.
#[derive(Clone, Copy, Debug)]
struct BiquadLowPass {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl BiquadLowPass {
    fn new(sample_rate: f64, cutoff_hz: f64, q: f64) -> Self {
        let fc = cutoff_hz.clamp(100.0, sample_rate * 0.48);
        let w0 = 2.0 * std::f64::consts::PI * fc / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - cos_w0) * 0.5) / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: ((1.0 - cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    fn process(&mut self, x: f64) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y as f32
    }
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a.max(1)
}

/// Anti-aliased streaming downsampler (4th-order Butterworth LPF + cubic interpolation)
/// producing fixed 20 ms (`FRAME_SAMPLES`) mono `i16` frames with drift-free rational phase.
pub struct StreamingDownsampler {
    src_step: u64,
    dst_step: u64,
    num: u64,
    prev: [f32; 2],
    has_prev: bool,
    lpf1: Option<BiquadLowPass>,
    lpf2: Option<BiquadLowPass>,
    pending: VecDeque<i16>,
}

impl StreamingDownsampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        let src_u = src_rate.max(8_000) as u64;
        let dst_u = dst_rate.max(8_000) as u64;
        let g = gcd_u64(src_u, dst_u);
        let src = src_u as f64;
        let dst = dst_u as f64;
        let (lpf1, lpf2) = if src > dst {
            let cutoff = dst * 0.42;
            (
                Some(BiquadLowPass::new(src, cutoff, 0.541_196_1)),
                Some(BiquadLowPass::new(src, cutoff, 1.306_563_0)),
            )
        } else {
            (None, None)
        };
        Self {
            src_step: src_u / g,
            dst_step: dst_u / g,
            num: 0,
            prev: [0.0; 2],
            has_prev: false,
            lpf1,
            lpf2,
            pending: VecDeque::with_capacity(FRAME_SAMPLES * 2),
        }
    }

    pub fn push_mono_f32(&mut self, samples: &[f32], mut on_frame: impl FnMut(Vec<i16>)) {
        if samples.is_empty() {
            return;
        }
        let filtered: Vec<f32> = if let (Some(f1), Some(f2)) = (&mut self.lpf1, &mut self.lpf2) {
            samples
                .iter()
                .map(|&s| f2.process(f1.process(s as f64) as f64))
                .collect()
        } else {
            samples.to_vec()
        };

        let len = filtered.len();
        let limit = (len as u64) * self.dst_step;
        let mut num = self.num;
        let sample_at = |idx: isize| -> f32 {
            if idx < 0 {
                if !self.has_prev {
                    filtered[0]
                } else if idx == -1 {
                    self.prev[1]
                } else {
                    self.prev[0]
                }
            } else {
                filtered[(idx as usize).min(len - 1)]
            }
        };

        while num < limit {
            let idx = (num / self.dst_step) as isize;
            let frac = (num % self.dst_step) as f32 / self.dst_step as f32;
            let xm1 = sample_at(idx - 1);
            let x0 = sample_at(idx);
            let x1 = sample_at(idx + 1);
            let x2 = sample_at(idx + 2);
            let val = cubic_catmull_rom(xm1, x0, x1, x2, frac).clamp(-1.0, 1.0);
            self.pending.push_back((val * 32767.0).round() as i16);
            if self.pending.len() >= FRAME_SAMPLES {
                let frame: Vec<i16> = self.pending.drain(..FRAME_SAMPLES).collect();
                on_frame(frame);
            }
            num += self.src_step;
        }
        self.num = num - limit;
        if len >= 2 {
            self.prev = [filtered[len - 2], filtered[len - 1]];
        } else {
            self.prev = [self.prev[1], filtered[0]];
        }
        self.has_prev = true;
    }
}

/// Stateful streaming upsampler (`src_rate -> dst_rate`, e.g. `16 kHz -> 48 kHz`) maintaining
/// drift-free rational phase and cubic sample history across consecutive 20 ms frames to
/// eliminate per-frame boundary clicks.
pub struct StreamingUpsampler {
    src_step: u64,
    dst_step: u64,
    num: u64,
    prev: [f32; 2],
    has_prev: bool,
}

impl StreamingUpsampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        let src_u = src_rate.max(8_000) as u64;
        let dst_u = dst_rate.max(8_000) as u64;
        let g = gcd_u64(src_u, dst_u);
        Self {
            src_step: src_u / g,
            dst_step: dst_u / g,
            num: 0,
            prev: [0.0; 2],
            has_prev: false,
        }
    }

    pub fn push_pcm_i16(&mut self, pcm: &[i16]) -> Vec<f32> {
        if pcm.is_empty() {
            return Vec::new();
        }
        if self.src_step == self.dst_step {
            return pcm.iter().map(|&s| s as f32 / 32768.0).collect();
        }
        let len = pcm.len();
        let limit = (len as u64) * self.dst_step;
        let est_out =
            ((limit.saturating_sub(self.num)).div_ceil(self.src_step) as usize).saturating_add(2);
        let mut out = Vec::with_capacity(est_out);

        let sample_at = |idx: isize| -> f32 {
            if idx < 0 {
                if !self.has_prev {
                    pcm[0] as f32 / 32768.0
                } else if idx == -1 {
                    self.prev[1]
                } else {
                    self.prev[0]
                }
            } else {
                pcm[(idx as usize).min(len - 1)] as f32 / 32768.0
            }
        };

        let mut num = self.num;
        while num < limit {
            let idx = (num / self.dst_step) as isize;
            let frac = (num % self.dst_step) as f32 / self.dst_step as f32;
            let xm1 = sample_at(idx - 1);
            let x0 = sample_at(idx);
            let x1 = sample_at(idx + 1);
            let x2 = sample_at(idx + 2);
            out.push(cubic_catmull_rom(xm1, x0, x1, x2, frac).clamp(-1.0, 1.0));
            num += self.src_step;
        }
        self.num = num - limit;
        if len >= 2 {
            self.prev = [pcm[len - 2] as f32 / 32768.0, pcm[len - 1] as f32 / 32768.0];
        } else {
            self.prev = [self.prev[1], pcm[0] as f32 / 32768.0];
        }
        self.has_prev = true;
        out
    }
}

#[inline]
fn cubic_catmull_rom(xm1: f32, x0: f32, x1: f32, x2: f32, t: f32) -> f32 {
    let a = -0.5 * xm1 + 1.5 * x0 - 1.5 * x1 + 0.5 * x2;
    let b = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c = -0.5 * xm1 + 0.5 * x1;
    let d = x0;
    ((a * t + b) * t + c) * t + d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_roundtrip() {
        let mut enc = OpusEncoder::new().unwrap();
        let pcm = vec![0i16; FRAME_SAMPLES];
        let pkt = enc.encode(&pcm).unwrap();
        assert!(!pkt.is_empty());
        assert!(pkt.len() < MAX_PACKET);

        let mut dec = OpusDecoder::new().unwrap();
        let out = dec.decode_vec(&pkt).unwrap();
        assert_eq!(out.len(), FRAME_SAMPLES);
    }

    #[test]
    fn rejects_wrong_frame_size() {
        let mut enc = OpusEncoder::new().unwrap();
        assert!(enc.encode(&[0i16; 100]).is_err());
    }

    #[test]
    fn resample() {
        let in48 = vec![0.0f32; 480];
        let out = resample_linear(&in48, 48_000, 16_000);
        assert_eq!(out.len(), 160);
    }

    #[test]
    fn streaming_downsampler_48k_to_16k_produces_exact_20ms_frames() {
        let mut ds = StreamingDownsampler::new(48_000, SAMPLE_RATE);
        let mut frames = Vec::new();
        // 48000 Hz * 0.06s = 2880 samples -> exactly 3 frames of 20ms @ 16kHz (3 * 320 = 960 samples).
        let input: Vec<f32> = (0..2880)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5)
            .collect();
        // Push odd-sized chunks (512 samples) mimicking a WASAPI/CoreAudio callback.
        for chunk in input.chunks(512) {
            ds.push_mono_f32(chunk, |f| frames.push(f));
        }
        assert_eq!(frames.len(), 3);
        for f in &frames {
            assert_eq!(f.len(), FRAME_SAMPLES);
            assert!(
                crate::audio::frame_rms(f) > 5_000,
                "440Hz sine wave energy must be preserved"
            );
        }
    }

    #[test]
    fn streaming_downsampler_attenuates_high_frequency_aliasing() {
        let mut ds = StreamingDownsampler::new(48_000, SAMPLE_RATE);
        let mut frames = Vec::new();
        // 19 kHz tone is above 8 kHz Nyquist of 16 kHz output and must be heavily attenuated.
        let input: Vec<f32> = (0..4800)
            .map(|i| (2.0 * std::f32::consts::PI * 19_000.0 * i as f32 / 48_000.0).sin() * 0.8)
            .collect();
        ds.push_mono_f32(&input, |f| frames.push(f));
        assert_eq!(frames.len(), 5);
        // After initial filter settle (frames[1..]), energy must be tiny.
        let tail_rms = crate::audio::frame_rms(&frames[3]);
        assert!(
            tail_rms < 400,
            "19 kHz tone should be anti-aliased below 400 RMS, got {tail_rms}"
        );
    }

    #[test]
    fn streaming_upsampler_16k_to_48k_continuous_across_frames() {
        let mut up = StreamingUpsampler::new(SAMPLE_RATE, 48_000);
        let mut all_out = Vec::new();
        for f in 0..5 {
            let pcm: Vec<i16> = (0..FRAME_SAMPLES)
                .map(|i| {
                    let t = (f * FRAME_SAMPLES + i) as f32 / SAMPLE_RATE as f32;
                    ((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 14_000.0) as i16
                })
                .collect();
            let chunk = up.push_pcm_i16(&pcm);
            assert_eq!(chunk.len(), 960);
            all_out.extend_from_slice(&chunk);
        }
        // Check smoothness across every 960-sample frame boundary (no click step).
        for b in 1..5 {
            let idx = b * 960;
            let diff = (all_out[idx] - all_out[idx - 1]).abs();
            assert!(
                diff < 0.08,
                "boundary jump at frame {b} too large: diff={diff}"
            );
        }
    }
}
