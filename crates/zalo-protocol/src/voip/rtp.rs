//! RTP for Zalo ZRTC: 12-byte header + `0xbede` extension (4-byte data)
//! `51 <tw_seq_hi> <tw_seq_lo> 00` (RFC 8285 ID 5, 16-bit big-endian transport-cc).
//! Audio and Video maintain separate `seq` (and SRTP `roc`) while sharing `tw_seq` (`ext_counter`).

use super::transport::ntp_now;
use crate::error::{Result, ZaloApiError};

pub const PT_OPUS: u8 = 112;
pub const PT_H264: u8 = 97;
pub const PT_H264_PARAM: u8 = 98;
pub const PT_VIDEO_STATS: u8 = 100;
pub const PT_HEVC_PARAM: u8 = 121;
pub const PT_HEVC: u8 = 122;

pub const AUDIO_CLOCK: u32 = 16_000;
pub const VIDEO_CLOCK: u32 = 90_000;
/// Max size of one ZRTC Annex-B fragment before `1c 80` / `1c 00` / `1c 40` splitting.
pub const MAX_SINGLE_NAL_BYTES: usize = 1140;
pub const ZRTC_VIDEO_CHUNK_BYTES: usize = 1140;

#[derive(Debug, Clone, PartialEq)]
pub struct RtpPacket {
    pub payload_type: u8,
    pub marker: bool,
    pub seq: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub ext_counter: u16,
    pub payload: Vec<u8>,
}

pub fn build_rtp_packet(
    payload_type: u8,
    marker: bool,
    seq: u16,
    timestamp: u32,
    ssrc: u32,
    ext_counter: u16,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(20 + payload.len());
    out.push(0x90); // V=2, X=1
    out.push(if marker { 0x80 } else { 0 } | (payload_type & 0x7f));
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&timestamp.to_be_bytes());
    out.extend_from_slice(&ssrc.to_be_bytes());
    out.extend_from_slice(&[0xbe, 0xde]); // extension profile RFC 8285
    out.extend_from_slice(&1u16.to_be_bytes()); // 1 word (4 bytes)
    let tw = ext_counter.to_be_bytes();
    out.extend_from_slice(&[0x51, tw[0], tw[1], 0x00]); // ID=5, len=2 (L=1)
    out.extend_from_slice(payload);
    out
}

/// Header and RFC 8285 extension metadata for a group-call video RTP packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupVideoRtpHeader {
    pub payload_type: u8,
    pub marker: bool,
    pub seq: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub ext_counter: u16,
    pub capture_us: u64,
    pub layer_tag: u8,
    pub layer_counter: u16,
}

/// Group call video: 5-word `0xbede` extension matching mobile clients:
/// `ID 3` (3 bytes, us timestamp), `ID 5` (16-bit TWCC), `ID 12` (3 bytes, layer/frame),
/// `ID 13` (7 bytes = 56-bit NTP), zero padding.
pub fn build_rtp_packet_video_group(header: GroupVideoRtpHeader, payload: &[u8]) -> Vec<u8> {
    build_rtp_packet_video_group_with_ntp(header, ntp_now(), payload)
}

fn build_rtp_packet_video_group_with_ntp(
    header: GroupVideoRtpHeader,
    ntp: (u32, u32),
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(36 + payload.len());
    out.push(0x90); // V=2, X=1
    out.push(if header.marker { 0x80 } else { 0 } | (header.payload_type & 0x7f));
    out.extend_from_slice(&header.seq.to_be_bytes());
    out.extend_from_slice(&header.timestamp.to_be_bytes());
    out.extend_from_slice(&header.ssrc.to_be_bytes());
    out.extend_from_slice(&[0xbe, 0xde, 0x00, 0x05]); // profile + 5 words (20 bytes)

    let t3 = (header.capture_us & 0x00ff_ffff) as u32;
    let tb = t3.to_be_bytes();
    out.push(0x32); // ID 3, len 3
    out.extend_from_slice(&tb[1..4]);

    let tw = header.ext_counter.to_be_bytes();
    out.push(0x51); // ID 5, len 2
    out.extend_from_slice(&tw);

    let fb = header.layer_counter.to_be_bytes();
    out.push(0xc2); // ID 12, len 3
    out.push(header.layer_tag);
    out.extend_from_slice(&fb);

    let (msw, lsw) = ntp;
    let msb = msw.to_be_bytes();
    out.push(0xd6); // ID 13, len 7 = low 7 bytes of 64-bit NTP
    out.extend_from_slice(&msb[1..4]);
    out.extend_from_slice(&lsw.to_be_bytes());

    out.push(0); // 1 padding byte to reach 20
    out.extend_from_slice(payload);
    out
}

/// Group call audio packet (`PT 112`): 3-word RTP header extension —
/// `ID 2` (1 byte, audio level 0..127) + `ID 13` (7 bytes = 56-bit NTP, aligned with RTCP SR) + 2 padding bytes.
pub fn build_rtp_packet_audio_group(
    marker: bool,
    seq: u16,
    timestamp: u32,
    ssrc: u32,
    level: u8,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(28 + payload.len());
    out.push(0x90); // V=2, X=1
    out.push(if marker { 0x80 } else { 0 } | (PT_OPUS & 0x7f));
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&timestamp.to_be_bytes());
    out.extend_from_slice(&ssrc.to_be_bytes());
    out.extend_from_slice(&[0xbe, 0xde, 0x00, 0x03]); // profile + 3 words (12 bytes)

    out.push(0x20); // ID 2, len 1
    out.push(level & 0x7f);

    let (msw, lsw) = ntp_now();
    let msb = msw.to_be_bytes();
    out.push(0xd6); // ID 13, len 7
    out.extend_from_slice(&msb[1..4]);
    out.extend_from_slice(&lsw.to_be_bytes());

    out.extend_from_slice(&[0, 0]); // padding to fill 12-byte extension
    out.extend_from_slice(payload);
    out
}

/// Video stats packet `PT 100` (sent periodically at ~2 packets/s): RTP + 5-word extension,
/// `ID 12 = 0`, `ID 13 = 0`, 1000-byte stats payload.
pub fn build_rtp_packet_video_stats(
    seq: u16,
    timestamp: u32,
    ssrc: u32,
    ext_counter: u16,
    capture_us: u64,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(36 + payload.len());
    out.push(0x90); // V=2, X=1
    out.push(100); // PT 100
    out.extend_from_slice(&seq.to_be_bytes());
    out.extend_from_slice(&timestamp.to_be_bytes());
    out.extend_from_slice(&ssrc.to_be_bytes());
    out.extend_from_slice(&[0xbe, 0xde, 0x00, 0x05]);
    let t3 = (capture_us & 0x00ff_ffff) as u32;
    let tb = t3.to_be_bytes();
    out.push(0x32);
    out.extend_from_slice(&tb[1..4]);
    let tw = ext_counter.to_be_bytes();
    out.push(0x51);
    out.extend_from_slice(&tw);
    out.extend_from_slice(&[0xc2, 0x00, 0x00, 0x00]); // ID 12 = 0
    out.extend_from_slice(&[0xd6, 0, 0, 0, 0, 0, 0, 0]); // ID 13 = 0
    out.push(0); // padding
    out.extend_from_slice(payload);
    out
}

/// Fragment an H.264/HEVC Annex-B access unit using Zalo ZRTC framing:
/// - `<= 1140` bytes: send the Annex-B packet intact.
/// - `> 1140` bytes: split into `<= 1140`-byte chunks with a 2-byte header `1c 80` (start), `1c 00` (middle), `1c 40` (end).
pub fn packetize_zrtc_annexb(annexb: &[u8]) -> Vec<Vec<u8>> {
    if annexb.is_empty() {
        return Vec::new();
    }
    if annexb.len() <= ZRTC_VIDEO_CHUNK_BYTES {
        return vec![annexb.to_vec()];
    }
    let mut out = Vec::with_capacity(annexb.len().div_ceil(ZRTC_VIDEO_CHUNK_BYTES));
    let mut off = 0;
    while off < annexb.len() {
        let end = (off + ZRTC_VIDEO_CHUNK_BYTES).min(annexb.len());
        let flag = if off == 0 {
            0x80
        } else if end == annexb.len() {
            0x40
        } else {
            0x00
        };
        let mut chunk = Vec::with_capacity(2 + (end - off));
        chunk.push(0x1c);
        chunk.push(flag);
        chunk.extend_from_slice(&annexb[off..end]);
        out.push(chunk);
        off = end;
    }
    out
}

/// Outbound packetizer (separate `audio_seq`/`audio_roc` and `video_seq`/`video_roc`, shared 16-bit `ext_counter`).
pub struct RtpPacketizer {
    pub ssrc: u32,
    audio_seq: u16,
    audio_roc: u32,
    video_seq: u16,
    video_roc: u32,
    audio_ts: u32,
    video_ts_base: u32,
    video_ts: u32,
    video_capture_anchor_us: Option<u64>,
    last_capture_us: Option<u64>,
    last_video_ts: Option<u32>,
    ext_counter: u16,
    audio_packets: u32,
    audio_octets: u32,
    video_packets: u32,
    video_octets: u32,
    group_video_ext: bool,
    id12_c03: u16,
}

impl RtpPacketizer {
    /// Create a packetizer sharing `ssrc` between audio and video with maximal (`0x8000`)
    /// sequence-space separation.
    ///
    /// WIRE-PROTOCOL CONSTRAINT (`F-30054c58ab`): Official Zalo ZRTC relays route 1-on-1 media
    /// using a single registered `ssrc` (`own_short`), receivers start with `roc = 0`, and
    /// `H264Assembler::is_unit_contiguous` requires contiguous `video_seq` (interleaving 50 Hz
    /// audio into the video sequence counter would create unskipped gaps inside multi-packet
    /// video frames). Separating `video_seq = audio_seq.wrapping_add(0x8000)` provides the
    /// maximum possible 32,768-packet separation before `roc = 0` overlap while preserving full
    /// ZRTC interop.
    pub fn new(ssrc: u32, seq: u16, ext_counter: u16) -> Self {
        Self::new_split(ssrc, seq, seq.wrapping_add(0x8000), ext_counter)
    }

    pub fn new_split(ssrc: u32, audio_seq: u16, video_seq: u16, ext_counter: u16) -> Self {
        Self {
            ssrc,
            audio_seq,
            audio_roc: 0,
            video_seq,
            video_roc: 0,
            audio_ts: 0,
            video_ts_base: rand::random::<u32>() & 0x7fff_ffff,
            video_ts: 0,
            video_capture_anchor_us: None,
            last_capture_us: None,
            last_video_ts: None,
            ext_counter,
            audio_packets: 0,
            audio_octets: 0,
            video_packets: 0,
            video_octets: 0,
            group_video_ext: false,
            id12_c03: 0,
        }
    }

    /// Enable 5-word group call extension (video ID 3/5/12/13, audio ID 2/13).
    pub fn enable_group_video_ext(&mut self) {
        self.group_video_ext = true;
    }

    fn next_audio(&mut self) -> (u16, u32, u16) {
        let seq = self.audio_seq;
        let roc = self.audio_roc;
        self.audio_seq = self.audio_seq.wrapping_add(1);
        if self.audio_seq == 0 {
            self.audio_roc = self.audio_roc.wrapping_add(1);
        }
        let tw = self.ext_counter;
        self.ext_counter = self.ext_counter.wrapping_add(1);
        (seq, roc, tw)
    }

    fn next_video(&mut self) -> (u16, u32, u16) {
        let seq = self.video_seq;
        let roc = self.video_roc;
        self.video_seq = self.video_seq.wrapping_add(1);
        if self.video_seq == 0 {
            self.video_roc = self.video_roc.wrapping_add(1);
        }
        let tw = self.ext_counter;
        self.ext_counter = self.ext_counter.wrapping_add(1);
        (seq, roc, tw)
    }

    /// Return `(rtp_bytes, roc)` for one 20 ms Opus packet.
    pub fn audio_with_roc(&mut self, opus: &[u8]) -> (Vec<u8>, u32) {
        let (seq, roc, tw) = self.next_audio();
        let ts = self.audio_ts;
        self.audio_ts = self.audio_ts.wrapping_add(AUDIO_CLOCK / 50);
        self.audio_packets = self.audio_packets.wrapping_add(1);
        self.audio_octets = self.audio_octets.wrapping_add(opus.len() as u32);
        let pkt = if self.group_video_ext {
            build_rtp_packet_audio_group(false, seq, ts, self.ssrc, 0x50, opus)
        } else {
            build_rtp_packet(PT_OPUS, false, seq, ts, self.ssrc, tw, opus)
        };
        (pkt, roc)
    }

    pub fn audio(&mut self, opus: &[u8]) -> Vec<u8> {
        self.audio_with_roc(opus).0
    }

    /// Snapshot outbound audio `(rtp_ts, packets, octets)` for RTCP Sender Report.
    pub fn audio_sender_stats(&self) -> (u32, u32, u32) {
        (self.audio_ts, self.audio_packets, self.audio_octets)
    }

    /// Snapshot outbound video `(rtp_ts, packets, octets)` for Video RTCP Sender Report (`PT 200`).
    pub fn video_sender_stats(&self) -> Option<(u32, u32, u32)> {
        if self.video_packets == 0 {
            return None;
        }
        self.last_video_ts
            .map(|ts| (ts, self.video_packets, self.video_octets))
    }

    /// Packetize one H.264 Annex-B access unit per Zalo Mobile ZRTC wire format.
    pub fn video_annexb_at_us(
        &mut self,
        annexb: &[u8],
        key: bool,
        capture_us: Option<u64>,
        fallback_elapsed_ms: Option<u64>,
    ) -> Vec<(Vec<u8>, u32)> {
        if annexb.is_empty() {
            return Vec::new();
        }
        let mut param_buf = Vec::new();
        let mut vcl_buf = Vec::new();
        let mut detected_key = key;
        for nal in split_annexb_units(annexb) {
            let raw = strip_annexb_prefix(nal);
            let Some(&hdr) = raw.first() else {
                continue;
            };
            let ntype = hdr & 0x1f;
            if ntype == 12 {
                continue;
            }
            if matches!(ntype, 7 | 8) {
                detected_key = true;
                param_buf.extend_from_slice(&[0, 0, 0, 1]);
                param_buf.extend_from_slice(raw);
            } else {
                if ntype == 5 {
                    detected_key = true;
                }
                vcl_buf.extend_from_slice(&[0, 0, 0, 1]);
                vcl_buf.extend_from_slice(raw);
            }
        }

        if param_buf.is_empty() && vcl_buf.is_empty() {
            return Vec::new();
        }

        let ts = if let Some(us) = capture_us {
            if self.last_capture_us.is_some_and(|prev| us < prev) {
                self.video_ts_base = self
                    .last_video_ts
                    .unwrap_or(self.video_ts_base)
                    .wrapping_add(VIDEO_CLOCK / 24);
                self.video_capture_anchor_us = Some(us);
            }
            let anchor = *self.video_capture_anchor_us.get_or_insert(us);
            let delta_ticks = ((us.saturating_sub(anchor) as u128 * 90) / 1000) as u32;
            let mut candidate = self.video_ts_base.wrapping_add(delta_ticks);
            if let Some(prev) = self.last_video_ts
                && (candidate == prev || candidate.wrapping_sub(prev) > 0x8000_0000)
            {
                candidate = prev.wrapping_add(90);
            }
            self.last_capture_us = Some(us);
            self.last_video_ts = Some(candidate);
            candidate
        } else if let Some(ms) = fallback_elapsed_ms {
            let mut candidate = self
                .video_ts_base
                .wrapping_add((ms.saturating_mul(90)) as u32);
            if let Some(prev) = self.last_video_ts
                && (candidate == prev || candidate.wrapping_sub(prev) > 0x8000_0000)
            {
                candidate = prev.wrapping_add(90);
            }
            self.last_video_ts = Some(candidate);
            candidate
        } else {
            let cur = self.video_ts;
            self.video_ts = self.video_ts.wrapping_add(VIDEO_CLOCK / 24);
            self.last_video_ts = Some(cur);
            cur
        };

        let mut au_buf = Vec::with_capacity(param_buf.len() + vcl_buf.len());
        au_buf.extend_from_slice(&param_buf);
        au_buf.extend_from_slice(&vcl_buf);

        let pt = if detected_key { PT_H264_PARAM } else { PT_H264 };
        let chunks = packetize_zrtc_annexb(&au_buf);
        let total = chunks.len();
        let base_us = capture_us.unwrap_or_else(|| fallback_elapsed_ms.unwrap_or(0) * 1000);
        let frame_ntp = if self.group_video_ext {
            ntp_now()
        } else {
            (0, 0)
        };
        let mut out = Vec::with_capacity(total);
        for (i, payload) in chunks.into_iter().enumerate() {
            let (seq, roc, tw) = self.next_video();
            let marker = i + 1 == total;
            self.video_packets = self.video_packets.wrapping_add(1);
            self.video_octets = self.video_octets.wrapping_add(payload.len() as u32);
            let pkt = if self.group_video_ext {
                self.id12_c03 = self.id12_c03.wrapping_add(1);
                build_rtp_packet_video_group_with_ntp(
                    GroupVideoRtpHeader {
                        payload_type: pt,
                        marker,
                        seq,
                        timestamp: ts,
                        ssrc: self.ssrc,
                        ext_counter: tw,
                        capture_us: base_us,
                        layer_tag: 0x03,
                        layer_counter: self.id12_c03,
                    },
                    frame_ntp,
                    &payload,
                )
            } else {
                build_rtp_packet(pt, marker, seq, ts, self.ssrc, tw, &payload)
            };
            out.push((pkt, roc));
        }
        out
    }

    pub fn video_annexb_with_roc(
        &mut self,
        annexb: &[u8],
        key: bool,
        elapsed_ms: Option<u64>,
    ) -> Vec<(Vec<u8>, u32)> {
        self.video_annexb_at_us(annexb, key, None, elapsed_ms)
    }

    /// Video stats packet `PT 100` sharing the video seq/SSRC.
    pub fn video_stats(&mut self, capture_us: u64, payload: &[u8]) -> (Vec<u8>, u32) {
        let (seq, roc, tw) = self.next_video();
        let ts = self.last_video_ts.unwrap_or(self.video_ts);
        (
            build_rtp_packet_video_stats(seq, ts, self.ssrc, tw, capture_us, payload),
            roc,
        )
    }

    /// Backward-compatible wrapper merging Annex-B NALs into 1 access unit.
    pub fn video_frame(&mut self, nals: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let mut annexb = Vec::new();
        let mut key = false;
        for nal in nals {
            if nal.is_empty() {
                continue;
            }
            let raw = strip_annexb_prefix(nal);
            if let Some(&hdr) = raw.first()
                && matches!(hdr & 0x1f, 5 | 7)
            {
                key = true;
            }
            if nal.starts_with(&[0, 0, 0, 1]) || nal.starts_with(&[0, 0, 1]) {
                annexb.extend_from_slice(nal);
            } else {
                annexb.extend_from_slice(&[0, 0, 0, 1]);
                annexb.extend_from_slice(nal);
            }
        }
        self.video_annexb_with_roc(&annexb, key, None)
            .into_iter()
            .map(|(pkt, _)| pkt)
            .collect()
    }
}

fn strip_annexb_prefix(nal: &[u8]) -> &[u8] {
    if nal.starts_with(&[0, 0, 0, 1]) {
        &nal[4..]
    } else if nal.starts_with(&[0, 0, 1]) {
        &nal[3..]
    } else {
        nal
    }
}

fn split_annexb_units(buf: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 2 < buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1 {
            let s = if i > 0 && buf[i - 1] == 0 { i - 1 } else { i };
            starts.push(s);
            i = if buf[s + 2] == 1 { s + 3 } else { s + 4 };
        } else {
            i += 1;
        }
    }
    if starts.is_empty() {
        return if buf.is_empty() {
            Vec::new()
        } else {
            vec![buf]
        };
    }
    let mut out = Vec::with_capacity(starts.len());
    for (idx, &start) in starts.iter().enumerate() {
        let end = starts.get(idx + 1).copied().unwrap_or(buf.len());
        if end > start {
            out.push(&buf[start..end]);
        }
    }
    out
}

/// Fast extraction of 16-bit Transport-Wide CC sequence (`RFC 8285 0xbede`, `ID = 5`, `len = 2`)
/// directly from the plaintext RTP header.
pub fn parse_rtp_twcc_seq(pkt: &[u8]) -> Option<u16> {
    if pkt.len() < 12 || (pkt[0] >> 6) != 2 || (pkt[0] & 0x10) == 0 {
        return None;
    }
    let hl = 12 + 4 * (pkt[0] & 0x0f) as usize;
    if pkt.len() < hl + 4 {
        return None;
    }
    let profile = u16::from_be_bytes([pkt[hl], pkt[hl + 1]]);
    let words = u16::from_be_bytes([pkt[hl + 2], pkt[hl + 3]]) as usize;
    let ext_end = hl + 4 + 4 * words;
    if profile != 0xbede || pkt.len() < ext_end {
        return None;
    }
    let mut o = hl + 4;
    while o < ext_end {
        let b = pkt[o];
        if b == 0 {
            o += 1;
            continue;
        }
        let id = b >> 4;
        let len = ((b & 0x0f) + 1) as usize;
        if id == 15 || o + 1 + len > ext_end {
            break;
        }
        if id == 5 && len == 2 {
            return Some(u16::from_be_bytes([pkt[o + 1], pkt[o + 2]]));
        }
        o += 1 + len;
    }
    None
}

pub fn parse_rtp(pkt: &[u8]) -> Result<RtpPacket> {
    if pkt.len() < 12 || (pkt[0] >> 6) != 2 {
        return Err(ZaloApiError::Message("invalid rtp header".into()));
    }
    let marker = (pkt[1] & 0x80) != 0;
    let payload_type = pkt[1] & 0x7f;
    let seq = u16::from_be_bytes([pkt[2], pkt[3]]);
    let timestamp = u32::from_be_bytes([pkt[4], pkt[5], pkt[6], pkt[7]]);
    let ssrc = u32::from_be_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
    let mut hl = 12 + 4 * (pkt[0] & 0x0f) as usize;
    let mut ext_counter = 0u16;
    if (pkt[0] & 0x10) != 0 {
        if pkt.len() < hl + 4 {
            return Err(ZaloApiError::Message("rtp extension too short".into()));
        }
        let profile = u16::from_be_bytes([pkt[hl], pkt[hl + 1]]);
        let words = u16::from_be_bytes([pkt[hl + 2], pkt[hl + 3]]) as usize;
        let ext_end = hl + 4 + 4 * words;
        if pkt.len() < ext_end {
            return Err(ZaloApiError::Message("invalid rtp payload length".into()));
        }
        if profile == 0xbede {
            let mut o = hl + 4;
            while o < ext_end {
                let b = pkt[o];
                if b == 0 {
                    o += 1;
                    continue;
                }
                let id = b >> 4;
                let len = ((b & 0x0f) + 1) as usize;
                if id == 15 || o + 1 + len > ext_end {
                    break;
                }
                if id == 5 && len == 2 {
                    ext_counter = u16::from_be_bytes([pkt[o + 1], pkt[o + 2]]);
                    break;
                }
                o += 1 + len;
            }
        }
        hl = ext_end;
    }
    if pkt.len() < hl {
        return Err(ZaloApiError::Message("invalid rtp payload length".into()));
    }
    Ok(RtpPacket {
        payload_type,
        marker,
        seq,
        timestamp,
        ssrc,
        ext_counter,
        payload: pkt[hl..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_roundtrip_and_16bit_twseq() {
        let mut p = RtpPacketizer::new(0x1122_3344, 100, 0x00ff);
        let pkt = p.audio(&[1, 2, 3]);
        let r = parse_rtp(&pkt).unwrap();
        assert_eq!(r.payload_type, PT_OPUS);
        assert!(!r.marker);
        assert_eq!(r.seq, 100);
        assert_eq!(r.ssrc, 0x1122_3344);
        assert_eq!(r.ext_counter, 0x00ff);
        assert_eq!(r.payload, vec![1, 2, 3]);
        let pkt2 = p.audio(&[4]);
        let r2 = parse_rtp(&pkt2).unwrap();
        assert_eq!(r2.seq, 101);
        assert_eq!(r2.ext_counter, 0x0100);
    }

    #[test]
    fn audio_and_video_use_separate_seq_and_shared_twseq() {
        let mut p = RtpPacketizer::new_split(7, 10, 500, 1);
        let a1 = parse_rtp(&p.audio(&[0xaa])).unwrap();
        let v_pkts =
            p.video_annexb_with_roc(&[0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1f], true, Some(100));
        assert_eq!(v_pkts.len(), 1);
        let v1 = parse_rtp(&v_pkts[0].0).unwrap();
        let a2 = parse_rtp(&p.audio(&[0xbb])).unwrap();

        assert_eq!(a1.seq, 10);
        assert_eq!(v1.seq, 500);
        assert_eq!(v1.payload_type, PT_H264_PARAM);
        assert!(v1.marker);
        assert_eq!(a2.seq, 11);
        assert_eq!(a1.ext_counter, 1);
        assert_eq!(v1.ext_counter, 2);
        assert_eq!(a2.ext_counter, 3);
    }

    #[test]
    fn group_video_ext_has_ids_3_5_12_13_like_iphone() {
        let mut p = RtpPacketizer::new_split(0x1bd2_bdb8, 1, 10, 6);
        p.enable_group_video_ext();
        let pkts = p.video_annexb_with_roc(&[0, 0, 0, 1, 0x65, 1, 2, 3], true, Some(123_456));
        let pkt = &pkts[0].0;
        assert_eq!(&pkt[12..14], &[0xbe, 0xde]);
        assert_eq!(u16::from_be_bytes([pkt[14], pkt[15]]), 5);
        let ext = &pkt[16..36];
        assert_eq!(ext[0], 0x32);
        assert_eq!(ext[4], 0x51);
        assert_eq!(ext[7], 0xc2);
        assert_eq!(ext[8], 0x03);
        assert_eq!(u16::from_be_bytes([ext[9], ext[10]]), 1);
        assert_eq!(ext[11], 0xd6);
        let expect_msw_hi = crate::voip::transport::ntp_now().0.to_be_bytes()[1];
        assert_eq!(ext[12], expect_msw_hi);
        assert_eq!(ext[19], 0);
        let r = parse_rtp(pkt).unwrap();
        assert_eq!(r.ext_counter, 6);
        assert_eq!(r.payload_type, PT_H264_PARAM);

        let big = vec![0u8; 2500];
        let mut au = vec![0, 0, 0, 1, 0x65];
        au.extend_from_slice(&big);
        let k3 = p.video_annexb_with_roc(&au, true, Some(123_456));
        assert!(k3.len() >= 3);
        for pkt in &k3 {
            assert_eq!(pkt.0[24], 0x03);
        }
        let c1 = u16::from_be_bytes([k3[0].0[25], k3[0].0[26]]);
        let c2 = u16::from_be_bytes([k3[1].0[25], k3[1].0[26]]);
        let c3 = u16::from_be_bytes([k3[2].0[25], k3[2].0[26]]);
        assert_eq!((c2, c3), (c1 + 1, c1 + 2));
        assert_eq!(&k3[0].0[28..35], &k3[1].0[28..35]);
        assert_eq!(&k3[0].0[28..35], &k3[2].0[28..35]);
    }

    #[test]
    fn group_audio_ext_has_id2_and_ntp_id13_like_zalo_pc() {
        let mut p = RtpPacketizer::new_split(0x1bd2_bdb8, 1, 10, 0);
        p.enable_group_video_ext();
        let pkt = p.audio(&[0x48, 0x31]);
        assert_eq!(&pkt[12..14], &[0xbe, 0xde]);
        assert_eq!(u16::from_be_bytes([pkt[14], pkt[15]]), 3);
        let ext = &pkt[16..28];
        assert_eq!(ext[0], 0x20);
        assert_eq!(ext[1] & 0x80, 0);
        assert_eq!(ext[2], 0xd6);
        let expect_msw_hi = crate::voip::transport::ntp_now().0.to_be_bytes()[1];
        assert_eq!(ext[3], expect_msw_hi);
        assert_eq!(&ext[10..12], &[0, 0]);
        let r = parse_rtp(&pkt).unwrap();
        assert_eq!(r.payload_type, PT_OPUS);
        assert_eq!(r.payload, vec![0x48, 0x31]);
    }

    #[test]
    fn audio_timestamp_step() {
        let mut p = RtpPacketizer::new(1, 1, 0);
        let a = parse_rtp(&p.audio(&[0])).unwrap();
        let b = parse_rtp(&p.audio(&[0])).unwrap();
        assert_eq!(b.timestamp - a.timestamp, 320);
    }

    #[test]
    fn video_zrtc_chunks_large_keyframe_and_delta() {
        let mut p = RtpPacketizer::new_split(9, 1, 10, 0);
        let mut key_au = vec![0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1f, 0, 0, 0, 1, 0x65];
        key_au.extend(vec![0xab; 2500]);
        let pkts = p.video_annexb_with_roc(&key_au, true, Some(200));
        assert_eq!(pkts.len(), 3);
        let f0 = parse_rtp(&pkts[0].0).unwrap();
        let f1 = parse_rtp(&pkts[1].0).unwrap();
        let f2 = parse_rtp(&pkts[2].0).unwrap();
        assert_eq!(f0.payload_type, PT_H264_PARAM);
        assert_eq!(f1.payload_type, PT_H264_PARAM);
        assert_eq!(f2.payload_type, PT_H264_PARAM);
        assert_eq!(&f0.payload[..2], &[0x1c, 0x80]);
        assert_eq!(&f1.payload[..2], &[0x1c, 0x00]);
        assert_eq!(&f2.payload[..2], &[0x1c, 0x40]);
        assert!(!f0.marker && !f1.marker && f2.marker);
        assert_eq!(f0.timestamp, f2.timestamp);

        let mut delta_au = vec![0, 0, 0, 1, 0x41];
        delta_au.extend(vec![0xcd; 1400]);
        let d_pkts = p.video_annexb_with_roc(&delta_au, false, Some(266));
        assert_eq!(d_pkts.len(), 2);
        let d0 = parse_rtp(&d_pkts[0].0).unwrap();
        let d1 = parse_rtp(&d_pkts[1].0).unwrap();
        assert_eq!(d0.payload_type, PT_H264);
        assert_eq!(d1.payload_type, PT_H264);
        assert_eq!(&d0.payload[..2], &[0x1c, 0x80]);
        assert_eq!(&d1.payload[..2], &[0x1c, 0x40]);
        assert!(!d0.marker && d1.marker);
    }

    #[test]
    fn packetizer_new_separates_audio_and_video_seq_by_half_space() {
        let mut p = RtpPacketizer::new(0x1234, 0x1000, 0);
        let a = parse_rtp(&p.audio(&[1, 2])).unwrap();
        let v_pkts = p.video_annexb_with_roc(&[0, 0, 0, 1, 0x65, 1], true, Some(10));
        let v = parse_rtp(&v_pkts[0].0).unwrap();
        assert_eq!(a.seq, 0x1000);
        assert_eq!(v.seq, 0x9000);
        assert_eq!(v.seq.wrapping_sub(a.seq), 0x8000);
    }
}
