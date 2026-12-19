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

/// Streaming linear downsampler producing fixed 20 ms (`FRAME_SAMPLES`) mono `i16` frames.
pub struct StreamingDownsampler {
    src_rate: f64,
    dst_rate: f64,
    phase: f64,
    prev_sample: f32,
    has_prev: bool,
    pending: VecDeque<i16>,
}

impl StreamingDownsampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            src_rate: src_rate.max(8_000) as f64,
            dst_rate: dst_rate.max(8_000) as f64,
            phase: 0.0,
            prev_sample: 0.0,
            has_prev: false,
            pending: VecDeque::with_capacity(FRAME_SAMPLES * 2),
        }
    }

    pub fn push_mono_f32(&mut self, samples: &[f32], mut on_frame: impl FnMut(Vec<i16>)) {
        if samples.is_empty() {
            return;
        }
        let step = self.src_rate / self.dst_rate;
        let len = samples.len();
        let mut pos = self.phase;
        while pos < len as f64 {
            let idx_f = pos.floor();
            let frac = (pos - idx_f) as f32;
            let s0 = if idx_f < 0.0 {
                if self.has_prev {
                    self.prev_sample
                } else {
                    samples[0]
                }
            } else {
                samples[idx_f as usize]
            };
            let next_i = (idx_f as isize + 1).clamp(0, (len - 1) as isize) as usize;
            let s1 = samples[next_i];
            let val = (s0 + (s1 - s0) * frac).clamp(-1.0, 1.0);
            self.pending.push_back((val * 32767.0).round() as i16);
            if self.pending.len() >= FRAME_SAMPLES {
                let frame: Vec<i16> = self.pending.drain(..FRAME_SAMPLES).collect();
                on_frame(frame);
            }
            pos += step;
        }
        self.phase = pos - len as f64;
        self.prev_sample = *samples.last().unwrap_or(&0.0);
        self.has_prev = true;
    }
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
}
