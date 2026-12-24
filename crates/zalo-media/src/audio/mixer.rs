//! Multi-SSRC Opus decoder, 20 ms jitter buffer, soft-clamping PCM mixer, and active speaker detection.

use std::collections::{HashMap, HashSet};

use super::FRAME_SAMPLES;
use super::jitter::AdaptiveOpusJitterBuffer;

/// 16-bit PCM RMS threshold to activate speaking state (`.speaking` on the participant grid).
/// ~700 (approx -33 dBFS) so ambient room noise does not continuously flicker the green border.
pub const SPEAKING_RMS_THRESHOLD: u16 = 700;
/// Number of 20 ms frames to hold speaking state after the last syllable (~300 ms anti-flicker for the green border).
pub const SPEAKING_HOLD_TICKS: u8 = 15;
const PEER_IDLE_EVICT_TICKS: u16 = 1_500; // ~30s @ 20ms
const MAX_GROUP_AUDIO_PEERS: usize = 32;

/// Compute RMS (root mean square) of a 16-bit mono PCM frame.
pub fn frame_rms(pcm: &[i16]) -> u16 {
    if pcm.is_empty() {
        return 0;
    }
    let sum_sq: u64 = pcm
        .iter()
        .map(|&s| {
            let v = s as i64;
            (v * v) as u64
        })
        .sum();
    ((sum_sq as f64 / pcm.len() as f64).sqrt().round() as u32).min(u16::MAX as u32) as u16
}

struct PeerDecodeStream {
    jitter: AdaptiveOpusJitterBuffer,
    speaking_hold: u8,
    was_speaking: bool,
    idle_ticks: u16,
}

/// Multi-SSRC Opus decoder + 20 ms PCM mixer (`i32` soft-clamp) + RMS-based active speaker detection.
pub struct MultiStreamOpusMixer {
    peers: HashMap<u32, PeerDecodeStream>,
    authorized_ssrcs: Option<HashSet<u32>>,
}

impl Default for MultiStreamOpusMixer {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiStreamOpusMixer {
    pub fn new() -> Self {
        Self {
            peers: HashMap::new(),
            authorized_ssrcs: None,
        }
    }

    /// Restrict accepted SSRCs to an authorized roster set (`None` allows any non-zero SSRC).
    pub fn set_authorized_ssrcs(&mut self, ssrcs: Option<HashSet<u32>>) {
        self.authorized_ssrcs = ssrcs;
    }

    pub fn active_peer_count(&self) -> usize {
        self.peers.len()
    }

    fn select_eviction_candidate(&self) -> Option<u32> {
        // Prefer peers that have never produced valid decoded PCM and have been idle >= 5 ticks.
        if let Some((&ssrc, _)) = self
            .peers
            .iter()
            .filter(|(_, p)| !p.jitter.decoded_ok() && p.idle_ticks >= 5)
            .max_by_key(|(_, p)| p.idle_ticks)
        {
            return Some(ssrc);
        }
        // Otherwise evict the longest-idle peer once it has been silent for >= 25 ticks (~500 ms).
        self.peers
            .iter()
            .filter(|(_, p)| p.idle_ticks >= 25)
            .max_by_key(|(_, p)| p.idle_ticks)
            .map(|(&ssrc, _)| ssrc)
    }

    /// Push 1 Opus packet for `ssrc` into that participant's adaptive jitter buffer.
    pub fn push_opus(&mut self, ssrc: u32, seq: u64, packet: &[u8]) {
        if ssrc == 0 || packet.is_empty() || packet.len() > super::MAX_PACKET {
            return;
        }
        if let Some(ref allowed) = self.authorized_ssrcs
            && !allowed.contains(&ssrc)
        {
            return;
        }
        // Validate Opus framing before creating a peer slot or mutating jitter state.
        if opus::packet::parse(packet).is_err() {
            return;
        }
        if !self.peers.contains_key(&ssrc) && self.peers.len() >= MAX_GROUP_AUDIO_PEERS {
            let Some(evict_ssrc) = self.select_eviction_candidate() else {
                return;
            };
            self.peers.remove(&evict_ssrc);
        }
        let stream = match self.peers.entry(ssrc) {
            std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
            std::collections::hash_map::Entry::Vacant(v) => {
                let Ok(jitter) = AdaptiveOpusJitterBuffer::new(true) else {
                    return;
                };
                v.insert(PeerDecodeStream {
                    jitter,
                    speaking_hold: 0,
                    was_speaking: false,
                    idle_ticks: 0,
                })
            }
        };
        let _ = stream.jitter.push_packet(seq, packet);
    }

    /// Pop 1 20 ms frame from the stream (decodes 20/40/60 ms, or uses FEC/PLC on packet loss).
    /// Returns `(pcm_frame, decoded_from_real_packet)`.
    fn next_frame(peer: &mut PeerDecodeStream) -> (Option<[i16; FRAME_SAMPLES]>, bool) {
        match peer.jitter.pop_frame() {
            Some(f) => (Some(f.pcm), f.from_real_packet),
            None => (None, false),
        }
    }

    /// Advance 1 20 ms tick: mix up to 1 frame per participant and return `(ssrc, speaking)` state changes.
    pub fn mix_tick(&mut self) -> (Option<[i16; FRAME_SAMPLES]>, Vec<(u32, bool)>) {
        let mut acc = [0i32; FRAME_SAMPLES];
        let mut any_audio = false;
        let mut deltas = Vec::new();
        let mut to_evict = Vec::new();

        for (&ssrc, peer) in self.peers.iter_mut() {
            let (frame_opt, decoded_real) = Self::next_frame(peer);
            if let Some(frame) = frame_opt {
                any_audio = true;
                if decoded_real {
                    peer.idle_ticks = 0;
                } else {
                    peer.idle_ticks = peer.idle_ticks.saturating_add(1);
                }
                for (dst, &sample) in acc.iter_mut().zip(frame.iter()) {
                    *dst += sample as i32;
                }
                if frame_rms(&frame) >= SPEAKING_RMS_THRESHOLD {
                    peer.speaking_hold = SPEAKING_HOLD_TICKS;
                } else {
                    peer.speaking_hold = peer.speaking_hold.saturating_sub(1);
                }
            } else {
                peer.idle_ticks = peer.idle_ticks.saturating_add(1);
                peer.speaking_hold = peer.speaking_hold.saturating_sub(1);
                if peer.idle_ticks >= PEER_IDLE_EVICT_TICKS {
                    to_evict.push(ssrc);
                }
            }

            let now_speaking = peer.speaking_hold > 0;
            if now_speaking != peer.was_speaking {
                peer.was_speaking = now_speaking;
                deltas.push((ssrc, now_speaking));
            }
        }

        for ssrc in to_evict {
            if let Some(removed) = self.peers.remove(&ssrc)
                && removed.was_speaking
            {
                deltas.push((ssrc, false));
            }
        }

        let mixed = if any_audio {
            let mut out = [0i16; FRAME_SAMPLES];
            for (dst, &sum) in out.iter_mut().zip(acc.iter()) {
                *dst = sum.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
            }
            Some(out)
        } else {
            None
        };
        (mixed, deltas)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::SAMPLE_RATE;
    use crate::audio::codec::OpusEncoder;

    #[test]
    fn multi_stream_opus_mixer_combines_peers_clamps_and_tracks_speaking() {
        let mut enc_a = OpusEncoder::new().unwrap();
        let mut enc_b = OpusEncoder::new().unwrap();
        let mut enc_c = OpusEncoder::new().unwrap();

        let tone = |amp: f64, freq_hz: f64| -> [i16; FRAME_SAMPLES] {
            let mut out = [0i16; FRAME_SAMPLES];
            for (i, dst) in out.iter_mut().enumerate() {
                let t = i as f64 / SAMPLE_RATE as f64;
                *dst = (amp * (2.0 * std::f64::consts::PI * freq_hz * t).sin()) as i16;
            }
            out
        };

        // Push 3 warmup frames to let the Opus encoder stabilize amplitude, then mix 3 loud SSRCs concurrently.
        let mut mixer = MultiStreamOpusMixer::new();
        for i in 0..3 {
            let pa = enc_a.encode(&tone(18_000.0, 440.0)).unwrap();
            let pb = enc_b.encode(&tone(18_000.0, 660.0)).unwrap();
            let pc = enc_c.encode(&tone(18_000.0, 880.0)).unwrap();
            let seq = i as u64 + 1;
            mixer.push_opus(1001, seq, &pa);
            mixer.push_opus(3003, seq, &pb);
            mixer.push_opus(4004, seq, &pc);
        }
        assert_eq!(mixer.active_peer_count(), 3);

        let mut turned_on = Vec::new();
        let mut mixed_rms = 0u16;
        for _ in 0..3 {
            let (mixed, deltas) = mixer.mix_tick();
            let pcm = mixed.expect("expected mixed frame when 3 peers are speaking");
            mixed_rms = mixed_rms.max(frame_rms(&pcm));
            for (ssrc, on) in deltas {
                if on {
                    turned_on.push(ssrc);
                }
            }
        }
        turned_on.sort_unstable();
        assert_eq!(turned_on, vec![1001, 3003, 4004]);
        assert!(
            mixed_rms > 2_000,
            "mixed frame must carry strong speech energy: {mixed_rms}"
        );

        // After exactly SPEAKING_HOLD_TICKS silent ticks, all 3 SSRCs clear speaking=false.
        let mut turned_off = Vec::new();
        for i in 0..(SPEAKING_HOLD_TICKS as usize + 16) {
            let (mixed, deltas) = mixer.mix_tick();
            // First 5 PLC frames (~100 ms) still emit comfort noise; silence thereafter.
            if i >= 6 {
                assert!(mixed.is_none());
            }
            for (ssrc, on) in deltas {
                if !on {
                    turned_off.push(ssrc);
                }
            }
        }
        turned_off.sort_unstable();
        assert_eq!(turned_off, vec![1001, 3003, 4004]);
    }

    #[test]
    fn mixer_fills_small_gap_with_plc_then_resyncs() {
        let mut enc = OpusEncoder::new().unwrap();
        let tone = |n: i16| -> [i16; FRAME_SAMPLES] {
            let mut out = [0i16; FRAME_SAMPLES];
            for (i, dst) in out.iter_mut().enumerate() {
                *dst = ((i as i32 * n as i32) % 8000) as i16;
            }
            out
        };
        let a = enc.encode(&tone(3)).unwrap();
        let b = enc.encode(&tone(5)).unwrap();
        let c = enc.encode(&tone(7)).unwrap();

        let mut mixer = MultiStreamOpusMixer::new();
        mixer.push_opus(7, 10, &a);
        mixer.push_opus(7, 11, &b);
        // 2 packets -> start playback; missing 12..14 then 15 arrives.
        assert!(mixer.mix_tick().0.is_some());
        assert!(mixer.mix_tick().0.is_some());
        mixer.push_opus(7, 15, &c);
        // PLC/FEC for 12, 13, 14 then decode 15 — always yields a frame or resyncs, never panics.
        let mut got = 0;
        for _ in 0..6 {
            if mixer.mix_tick().0.is_some() {
                got += 1;
            }
        }
        assert!(
            got >= 3,
            "expected PLC/FEC frames on packet loss, got={got}"
        );
    }

    #[test]
    fn mixer_recovers_slightly_late_packet_under_clock_drift() {
        let mut enc = OpusEncoder::new().unwrap();
        let tone = |freq: f64| -> [i16; FRAME_SAMPLES] {
            let mut out = [0i16; FRAME_SAMPLES];
            for (i, dst) in out.iter_mut().enumerate() {
                let t = i as f64 / SAMPLE_RATE as f64;
                *dst = (12_000.0 * (2.0 * std::f64::consts::PI * freq * t).sin()) as i16;
            }
            out
        };
        let p1 = enc.encode(&tone(440.0)).unwrap();
        let p2 = enc.encode(&tone(440.0)).unwrap();
        let p3 = enc.encode(&tone(520.0)).unwrap();

        let mut mixer = MultiStreamOpusMixer::new();
        mixer.push_opus(99, 1, &p1);
        mixer.push_opus(99, 2, &p2);
        assert!(mixer.mix_tick().0.is_some()); // play seq=1
        assert!(mixer.mix_tick().0.is_some()); // play seq=2
        // Tick 3 skews (seq=3 not yet arrived) -> run 1 PLC, next=4.
        assert!(mixer.mix_tick().0.is_some());
        // Immediately after, seq=3 arrives 1 tick late -> must be recovered and played as real audio, not dropped!
        mixer.push_opus(99, 3, &p3);
        let recovered = mixer
            .mix_tick()
            .0
            .expect("1-tick late packet should still play smoothly");
        assert!(
            frame_rms(&recovered) > 1_000,
            "recovered frame must carry real audio energy"
        );
    }

    #[test]
    fn mixer_rejects_invalid_opus_and_evicts_idle_slot_when_full() {
        let mut enc = OpusEncoder::new().unwrap();
        let valid_pkt = enc.encode(&[0i16; FRAME_SAMPLES]).unwrap();

        let mut mixer = MultiStreamOpusMixer::new();
        // Malformed Opus framing (e.g. code=3 zero-length or truncated) must not allocate a slot.
        mixer.push_opus(500, 1, &[0xFF]);
        assert_eq!(mixer.active_peer_count(), 0);

        // Fill all 32 slots with fake SSRCs that fail to decode real audio or stay idle.
        for i in 1..=MAX_GROUP_AUDIO_PEERS {
            mixer.push_opus(i as u32, 1, &valid_pkt);
        }
        assert_eq!(mixer.active_peer_count(), MAX_GROUP_AUDIO_PEERS);

        // Advance 6 ticks so all un-decoded slots are idle >= 5 ticks.
        for _ in 0..6 {
            let _ = mixer.mix_tick();
        }
        // A new real participant SSRC can evict an idle/non-decoding slot instead of being silenced.
        mixer.push_opus(9999, 1, &valid_pkt);
        assert_eq!(mixer.active_peer_count(), MAX_GROUP_AUDIO_PEERS);
        assert!(mixer.peers.contains_key(&9999));
    }

    #[test]
    fn mixer_enforces_authorized_ssrc_allowlist() {
        let mut enc = OpusEncoder::new().unwrap();
        let valid_pkt = enc.encode(&[0i16; FRAME_SAMPLES]).unwrap();
        let mut mixer = MultiStreamOpusMixer::new();
        mixer.set_authorized_ssrcs(Some([101u32].into_iter().collect()));
        mixer.push_opus(999, 1, &valid_pkt);
        assert_eq!(mixer.active_peer_count(), 0);
        mixer.push_opus(101, 1, &valid_pkt);
        assert_eq!(mixer.active_peer_count(), 1);
    }
}
