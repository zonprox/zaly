//! Shared adaptive Opus jitter buffer with RFC 3550 jitter EWMA, loss tracking,
//! Opus in-band FEC, bounded PLC (`<= 5` ticks), and clock-drift late-packet recovery.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use super::codec::OpusDecoder;
use super::{FRAME_SAMPLES, MAX_PACKET};

pub const MIN_JITTER_TARGET_FRAMES: usize = 2;
pub const MAX_JITTER_TARGET_FRAMES: usize = 6;
pub const HARD_CAP_JITTER_FRAMES: usize = 12;
pub const MAX_PLC_TICKS: u8 = 5;

/// Result of popping one 20 ms decoded mono PCM frame from [`AdaptiveOpusJitterBuffer`].
pub struct PoppedAudioFrame {
    pub pcm: [i16; FRAME_SAMPLES],
    pub from_real_packet: bool,
}

/// Adaptive Opus jitter buffer shared by 1-on-1 `AudioEngine` and group `MultiStreamOpusMixer`.
pub struct AdaptiveOpusJitterBuffer {
    dec: OpusDecoder,
    packets: BTreeMap<u64, Vec<u8>>,
    pcm_queue: VecDeque<i16>,
    next: Option<u64>,
    first_at: Option<Instant>,
    underruns: u8,
    decoded_ok: bool,
    require_prior_decode_for_plc: bool,
    // RFC 3550 inter-arrival jitter & loss adaptation state.
    last_arrival: Option<Instant>,
    last_rx_seq: Option<u64>,
    jitter_ms: f32,
    loss_ewma: f32,
    target_frames: usize,
    clean_ticks: u16,
}

impl AdaptiveOpusJitterBuffer {
    pub fn new(require_prior_decode_for_plc: bool) -> Result<Self, super::AudioError> {
        Ok(Self {
            dec: OpusDecoder::new()?,
            packets: BTreeMap::new(),
            pcm_queue: VecDeque::with_capacity(FRAME_SAMPLES * 4),
            next: None,
            first_at: None,
            underruns: 0,
            decoded_ok: false,
            require_prior_decode_for_plc,
            last_arrival: None,
            last_rx_seq: None,
            jitter_ms: 0.0,
            loss_ewma: 0.0,
            target_frames: MIN_JITTER_TARGET_FRAMES,
            clean_ticks: 0,
        })
    }

    pub fn target_frames(&self) -> usize {
        self.target_frames
    }

    pub fn jitter_ms(&self) -> f32 {
        self.jitter_ms
    }

    pub fn loss_ratio(&self) -> f32 {
        self.loss_ewma
    }

    pub fn decoded_ok(&self) -> bool {
        self.decoded_ok
    }

    pub fn buffered_packets(&self) -> usize {
        self.packets.len()
    }

    /// Push a validated Opus packet at `Instant::now()`. Returns `true` if accepted.
    pub fn push_packet(&mut self, seq: u64, packet: &[u8]) -> bool {
        self.push_packet_at(seq, packet, Instant::now())
    }

    /// Deterministic variant of [`Self::push_packet`] accepting an explicit arrival timestamp.
    pub fn push_packet_at(&mut self, seq: u64, packet: &[u8], now: Instant) -> bool {
        if packet.is_empty() || packet.len() > MAX_PACKET {
            return false;
        }
        if opus::packet::parse(packet).is_err() {
            return false;
        }

        // Update RFC 3550 inter-arrival jitter EWMA and loss EWMA before playout checks.
        if let (Some(prev_at), Some(prev_seq)) = (self.last_arrival, self.last_rx_seq) {
            if seq > prev_seq {
                let seq_delta = seq - prev_seq;
                if seq_delta <= 100 {
                    let expected_ms = (seq_delta as f32) * 20.0;
                    let actual_ms = now.saturating_duration_since(prev_at).as_secs_f32() * 1000.0;
                    let d = (actual_ms - expected_ms).abs();
                    self.jitter_ms += (d - self.jitter_ms) / 16.0;
                }
                let lost = seq_delta.saturating_sub(1).min(16) as f32;
                let sample_loss = lost / seq_delta as f32;
                self.loss_ewma = self.loss_ewma * 0.90 + sample_loss * 0.10;
            }
            self.last_arrival = Some(now);
            if seq > prev_seq {
                self.last_rx_seq = Some(seq);
            }
        } else {
            self.last_arrival = Some(now);
            self.last_rx_seq = Some(seq);
        }
        self.update_target_frames();

        if let Some(n) = self.next
            && seq < n
        {
            // Recover a slightly late packet (1-3 ticks) right after PLC under clock drift.
            if self.packets.is_empty() && self.underruns > 0 && n.saturating_sub(seq) <= 3 {
                self.next = Some(seq);
                self.underruns = 0;
            } else {
                return false;
            }
        }

        // Enforce hard latency cap (`HARD_CAP_JITTER_FRAMES` = 12 frames / 240 ms).
        while self.packets.len() >= HARD_CAP_JITTER_FRAMES {
            if let Some(k) = self.packets.keys().next().copied() {
                self.packets.remove(&k);
                if self.next.is_some_and(|n| n <= k) {
                    self.next = self.packets.keys().next().copied();
                }
            } else {
                break;
            }
        }

        self.packets.insert(seq, packet.to_vec());
        if self.first_at.is_none() {
            self.first_at = Some(now);
        }
        true
    }

    fn update_target_frames(&mut self) {
        let desired = if self.jitter_ms >= 55.0 || self.loss_ewma >= 0.08 {
            6
        } else if self.jitter_ms >= 40.0 || self.loss_ewma >= 0.05 {
            5
        } else if self.jitter_ms >= 26.0 || self.loss_ewma >= 0.025 {
            4
        } else if self.jitter_ms >= 14.0 || self.loss_ewma >= 0.01 {
            3
        } else {
            MIN_JITTER_TARGET_FRAMES
        }
        .clamp(MIN_JITTER_TARGET_FRAMES, MAX_JITTER_TARGET_FRAMES);

        if desired > self.target_frames {
            self.target_frames = desired;
            self.clean_ticks = 0;
        }
    }

    fn decay_target_if_clean(&mut self) {
        let desired = if self.jitter_ms >= 55.0 || self.loss_ewma >= 0.08 {
            6
        } else if self.jitter_ms >= 40.0 || self.loss_ewma >= 0.05 {
            5
        } else if self.jitter_ms >= 26.0 || self.loss_ewma >= 0.025 {
            4
        } else if self.jitter_ms >= 14.0 || self.loss_ewma >= 0.01 {
            3
        } else {
            MIN_JITTER_TARGET_FRAMES
        };
        if desired < self.target_frames {
            self.clean_ticks = self.clean_ticks.saturating_add(1);
            if self.clean_ticks >= 75 {
                self.target_frames = self.target_frames.saturating_sub(1).max(desired);
                self.clean_ticks = 0;
            }
        } else {
            self.clean_ticks = 0;
        }
    }

    fn pop_pcm_frame(&mut self) -> Option<[i16; FRAME_SAMPLES]> {
        if self.pcm_queue.len() < FRAME_SAMPLES {
            return None;
        }
        let mut out = [0i16; FRAME_SAMPLES];
        for dst in out.iter_mut() {
            *dst = self.pcm_queue.pop_front().unwrap_or(0);
        }
        Some(out)
    }

    /// Pop one 20 ms mono PCM frame (`320` samples), running FEC/PLC on gaps up to `MAX_PLC_TICKS`.
    pub fn pop_frame(&mut self) -> Option<PoppedAudioFrame> {
        self.pop_frame_at(Instant::now())
    }

    /// Deterministic variant of [`Self::pop_frame`] accepting an explicit timestamp.
    pub fn pop_frame_at(&mut self, now: Instant) -> Option<PoppedAudioFrame> {
        if let Some(pcm) = self.pop_pcm_frame() {
            return Some(PoppedAudioFrame {
                pcm,
                from_real_packet: self.decoded_ok,
            });
        }

        self.decay_target_if_clean();

        if self.next.is_none() && !self.packets.is_empty() {
            let max_wait = Duration::from_millis((self.target_frames as u64) * 20 + 40);
            let ready = self.packets.len() >= self.target_frames
                || self
                    .first_at
                    .is_some_and(|t| now.saturating_duration_since(t) >= max_wait);
            if ready {
                self.next = self.packets.keys().next().copied();
                self.underruns = 0;
            }
        }

        // Trim oldest packet if burst buildup exceeds `max(target_frames + 3, 7)` (bounded <= 12).
        let trim_threshold = (self.target_frames + 3).clamp(7, HARD_CAP_JITTER_FRAMES - 1);
        if self.packets.len() > trim_threshold
            && let Some(oldest) = self.packets.keys().next().copied()
        {
            self.packets.remove(&oldest);
            if self.next.is_some_and(|n| n <= oldest) {
                self.next = self.packets.keys().next().copied();
            }
        }

        let seq = self.next?;
        let mut decode_buf = [0i16; FRAME_SAMPLES * 6];

        if let Some(pkt) = self.packets.remove(&seq) {
            self.underruns = 0;
            let mut decoded_real = false;
            if let Ok(n) = self.dec.decode(&pkt, &mut decode_buf, false)
                && n > 0
            {
                self.pcm_queue.extend(&decode_buf[..n]);
                self.decoded_ok = true;
                decoded_real = true;
            }
            self.next = Some(seq + 1);
            return self.pop_pcm_frame().map(|pcm| PoppedAudioFrame {
                pcm,
                from_real_packet: decoded_real,
            });
        }

        if self.require_prior_decode_for_plc && !self.decoded_ok {
            self.next = self.packets.keys().next().copied();
            return None;
        }

        self.loss_ewma = (self.loss_ewma * 0.96 + 0.04).min(1.0);
        self.update_target_frames();

        let next_key = self.packets.range((seq + 1)..).next().map(|(k, _)| *k);
        match next_key {
            Some(k) if k.saturating_sub(seq) <= MAX_PLC_TICKS as u64 => {
                let mut decoded = false;
                if k == seq + 1
                    && let Some(pkt) = self.packets.get(&k)
                    && let Ok(n) = self.dec.decode(pkt, &mut decode_buf[..FRAME_SAMPLES], true)
                    && n > 0
                {
                    self.pcm_queue.extend(&decode_buf[..n]);
                    decoded = true;
                }
                if !decoded
                    && let Ok(n) = self
                        .dec
                        .decode(&[], &mut decode_buf[..FRAME_SAMPLES], false)
                    && n > 0
                {
                    self.pcm_queue.extend(&decode_buf[..n]);
                }
                self.underruns = self.underruns.saturating_add(1);
                self.next = Some(seq + 1);
            }
            Some(k) => {
                self.next = Some(k);
            }
            None => {
                if self.underruns < MAX_PLC_TICKS {
                    if let Ok(n) = self
                        .dec
                        .decode(&[], &mut decode_buf[..FRAME_SAMPLES], false)
                        && n > 0
                    {
                        self.pcm_queue.extend(&decode_buf[..n]);
                    }
                    self.underruns = self.underruns.saturating_add(1);
                    self.next = Some(seq + 1);
                } else {
                    self.next = None;
                    self.first_at = None;
                    self.underruns = 0;
                }
            }
        }

        self.pop_pcm_frame().map(|pcm| PoppedAudioFrame {
            pcm,
            from_real_packet: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::codec::OpusEncoder;

    #[test]
    fn adaptive_target_expands_on_jitter_and_recovers_when_clean() {
        let mut enc = OpusEncoder::new().unwrap();
        let pkt = enc.encode(&[400i16; FRAME_SAMPLES]).unwrap();
        let mut jb = AdaptiveOpusJitterBuffer::new(false).unwrap();
        assert_eq!(jb.target_frames(), MIN_JITTER_TARGET_FRAMES);

        let base = Instant::now();
        // Simulate severe arrival jitter (alternating +80 ms / +0 ms bursts).
        let mut t = base;
        for seq in 1..=24u64 {
            let delta_ms = if seq % 2 == 0 { 90 } else { 2 };
            t += Duration::from_millis(delta_ms);
            assert!(jb.push_packet_at(seq, &pkt, t));
        }
        assert!(
            jb.target_frames() > MIN_JITTER_TARGET_FRAMES
                && jb.target_frames() <= MAX_JITTER_TARGET_FRAMES,
            "target_frames must expand under jitter (got={}, jitter_ms={})",
            jb.target_frames(),
            jb.jitter_ms()
        );

        // Hard cap never exceeds 12 buffered packets.
        assert!(jb.buffered_packets() <= HARD_CAP_JITTER_FRAMES);

        // Now feed steady 20 ms packets + drain so jitter EWMA decays back toward 2 frames.
        for seq in 25..=320u64 {
            t += Duration::from_millis(20);
            jb.push_packet_at(seq, &pkt, t);
            let _ = jb.pop_frame_at(t);
        }
        assert_eq!(jb.target_frames(), MIN_JITTER_TARGET_FRAMES);
    }

    #[test]
    fn bounded_plc_stops_after_five_ticks_and_rejects_invalid_opus() {
        let mut enc = OpusEncoder::new().unwrap();
        let pkt = enc.encode(&[1000i16; FRAME_SAMPLES]).unwrap();
        let mut jb = AdaptiveOpusJitterBuffer::new(true).unwrap();

        assert!(!jb.push_packet(1, &[0xFF]));
        assert_eq!(jb.buffered_packets(), 0);

        let t0 = Instant::now();
        assert!(jb.push_packet_at(1, &pkt, t0));
        assert!(jb.push_packet_at(2, &pkt, t0 + Duration::from_millis(20)));
        assert!(jb.pop_frame_at(t0 + Duration::from_millis(20)).is_some());
        assert!(jb.pop_frame_at(t0 + Duration::from_millis(40)).is_some());

        for i in 0..MAX_PLC_TICKS {
            let f = jb.pop_frame_at(t0 + Duration::from_millis(60 + i as u64 * 20));
            assert!(f.is_some(), "expected PLC frame {i}");
        }
        assert!(
            jb.pop_frame_at(t0 + Duration::from_millis(200)).is_none(),
            "PLC must stop after MAX_PLC_TICKS"
        );
    }
}
