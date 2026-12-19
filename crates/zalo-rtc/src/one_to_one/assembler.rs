//! H.264 / HEVC RTP packet reassembly into Annex-B access units (ZRTC + FU-A + STAP-A).

use std::collections::{BTreeMap, BTreeSet};

use zalo_protocol::voip::rtp::{PT_HEVC, PT_HEVC_PARAM, RtpPacket};

pub const MAX_PENDING_UNITS: usize = 4;
pub const MAX_PENDING_PACKETS_PER_UNIT: usize = 512;
pub const MAX_PENDING_TOTAL_PACKETS: usize = 1024;
pub const MAX_PENDING_UNIT_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_PENDING_TOTAL_BYTES: usize = 4 * 1024 * 1024;

/// Assemble H.264 NALs from the capture pipe into complete Access Units
/// along AUD (NAL 9) / SPS (7) / PPS (8) / `first_mb_in_slice == 0` boundaries
/// so a single frame is never split across two RTP timestamps.
#[derive(Default)]
pub struct AuAssembler {
    cur: Vec<u8>,
    has_vcl: bool,
}

impl AuAssembler {
    pub fn push_nal(&mut self, nal: &[u8]) -> Option<Vec<u8>> {
        let body = strip_prefix(nal);
        let &hdr = body.first()?;
        let ntype = hdr & 0x1f;
        let is_vcl = matches!(ntype, 1..=5);
        // MSB of `body[1]` (`0x80`) corresponds to Exp-Golomb `first_mb_in_slice == 0`.
        let is_first_slice = is_vcl && body.get(1).is_some_and(|b| (b & 0x80) != 0);
        let starts_new_au =
            self.has_vcl && (ntype == 9 || matches!(ntype, 6..=8) || is_first_slice);

        let emitted = if starts_new_au {
            self.has_vcl = false;
            let out = std::mem::take(&mut self.cur);
            (!out.is_empty()).then_some(out)
        } else {
            None
        };

        // Omit AUD (type 9) over the wire — used solely as a local frame delimiter.
        if ntype != 9 {
            self.cur.extend_from_slice(nal);
            if is_vcl {
                self.has_vcl = true;
            }
        }
        emitted
    }
}

pub fn au_has_key(annexb: &[u8]) -> bool {
    for nal in split_annexb_nals(annexb) {
        let body = strip_prefix(&nal);
        if let Some(&hdr) = body.first()
            && matches!(hdr & 0x1f, 5 | 7)
        {
            return true;
        }
    }
    false
}

#[derive(Default)]
pub struct H264Assembler {
    pending: BTreeMap<u32, PendingUnit>,
    pending_packets: usize,
    pending_bytes: usize,
    last_ts: Option<u32>,
    last_sps: Vec<u8>,
    last_pps: Vec<u8>,
    last_hevc_vps: Vec<u8>,
    last_hevc_sps: Vec<u8>,
    last_hevc_pps: Vec<u8>,
    last_emitted_idx: Option<u64>,
    /// Confirmed `ext_seq` values for `PT 100` (stats/probe) packets sharing the video seq space,
    /// preventing `is_unit_contiguous` from dropping large screen-share frames when `PT 100` interleaves.
    skipped_seqs: BTreeSet<u64>,
}

#[derive(Default)]
struct PendingUnit {
    packets: BTreeMap<u64, RtpPacket>,
    bytes: usize,
    has_marker: bool,
}

#[derive(Debug, Clone)]
pub struct VideoFrame {
    pub annexb: Vec<u8>,
    pub key: bool,
    pub hevc: bool,
}

fn is_zrtc_fragment(p: &[u8]) -> bool {
    p.len() >= 2 && p[0] == 0x1c && (p[1] & 0x3f) == 0
}

fn is_continuation_fragment(p: &[u8]) -> bool {
    if is_zrtc_fragment(p) {
        return (p[1] & 0x80) == 0;
    }
    p.len() >= 2 && (p[0] & 0x1f) == 28 && (p[1] & 0x80) == 0
}

/// Verify that a fragmented unit's start/end flags are closed so truncated half-frames
/// are never fed into `LiveVideoDecoder`.
fn has_valid_fragment_end(first: &[u8], last: &[u8]) -> bool {
    if is_zrtc_fragment(first) {
        return is_zrtc_fragment(last) && (last[1] & 0x40) != 0;
    }
    if first.len() >= 2 && (first[0] & 0x1f) == 28 && (first[1] & 0x80) != 0 {
        return last.len() >= 2 && (last[0] & 0x1f) == 28 && (last[1] & 0x40) != 0;
    }
    true
}

impl H264Assembler {
    pub fn pending_unit_count(&self) -> usize {
        self.pending.len()
    }

    pub fn pending_packet_count(&self) -> usize {
        self.pending_packets
    }

    pub fn pending_bytes(&self) -> usize {
        self.pending_bytes
    }

    fn remove_pending_unit(&mut self, ts: u32) -> Option<PendingUnit> {
        let unit = self.pending.remove(&ts)?;
        self.pending_packets = self.pending_packets.saturating_sub(unit.packets.len());
        self.pending_bytes = self.pending_bytes.saturating_sub(unit.bytes);
        Some(unit)
    }

    /// Record an `ext_seq` belonging to a non-media (`PT 100`) packet interleaved in `video_seq` space.
    pub fn note_skipped_seq(&mut self, idx: u64) {
        self.skipped_seqs.insert(idx);
        while self.skipped_seqs.len() > 256 {
            let Some(&oldest) = self.skipped_seqs.iter().next() else {
                break;
            };
            self.skipped_seqs.remove(&oldest);
        }
    }

    /// Clear partially reassembled frame buffers (when peer toggles screen share or switches streams).
    pub fn reset(&mut self) {
        self.pending.clear();
        self.pending_packets = 0;
        self.pending_bytes = 0;
        self.last_ts = None;
        self.last_emitted_idx = None;
        self.skipped_seqs.clear();
    }

    fn is_unit_contiguous(&self, u: &PendingUnit) -> bool {
        let Some(&min_i) = u.packets.keys().next() else {
            return false;
        };
        let Some(&max_i) = u.packets.keys().next_back() else {
            return false;
        };
        let span = max_i.saturating_sub(min_i) + 1;
        let len = u.packets.len() as u64;
        if span == len {
            return true;
        }
        let missing = span.saturating_sub(len);
        if missing > 8 || self.skipped_seqs.is_empty() {
            return false;
        }
        (min_i..=max_i).all(|s| u.packets.contains_key(&s) || self.skipped_seqs.contains(&s))
    }

    pub fn push(&mut self, pkt: RtpPacket, roc: u32) -> (Vec<VideoFrame>, bool) {
        let (out, gap, _) = self.push_with_loss(pkt, roc);
        (out, gap)
    }

    /// Like [`Self::push`], with a separate `frame_lost` flag: `true` only when a frame is actually
    /// dropped/truncated (not triggered by a benign 1-seq gap from an interleaved `PT 100` packet).
    pub fn push_with_loss(&mut self, pkt: RtpPacket, roc: u32) -> (Vec<VideoFrame>, bool, bool) {
        let pkt_bytes = pkt.payload.len();
        if pkt_bytes > MAX_PENDING_UNIT_BYTES {
            return (Vec::new(), true, true);
        }

        let idx = ((roc as u64) << 16) | (pkt.seq as u64);
        let ts = pkt.timestamp;
        // Zavi SFU omits the marker bit on most video packets; a timestamp transition closes prior units.
        if self.last_ts.is_some_and(|prev| prev != ts) {
            for (&old_ts, unit) in self.pending.iter_mut() {
                if old_ts != ts {
                    unit.has_marker = true;
                }
            }
        }
        self.last_ts = Some(ts);
        let is_end_frag = (is_zrtc_fragment(&pkt.payload) && (pkt.payload[1] & 0x40) != 0)
            || (pkt.payload.len() >= 2
                && (pkt.payload[0] & 0x1f) == 28
                && (pkt.payload[1] & 0x40) != 0);
        let (unit_packets_len, unit_bytes) = {
            let unit = self.pending.entry(ts).or_default();
            if pkt.marker || is_end_frag {
                unit.has_marker = true;
            }
            match unit.packets.insert(idx, pkt) {
                Some(prev) => {
                    let prev_len = prev.payload.len();
                    unit.bytes = unit
                        .bytes
                        .saturating_sub(prev_len)
                        .saturating_add(pkt_bytes);
                    self.pending_bytes = self
                        .pending_bytes
                        .saturating_sub(prev_len)
                        .saturating_add(pkt_bytes);
                }
                None => {
                    unit.bytes = unit.bytes.saturating_add(pkt_bytes);
                    self.pending_bytes = self.pending_bytes.saturating_add(pkt_bytes);
                    self.pending_packets = self.pending_packets.saturating_add(1);
                }
            }
            (unit.packets.len(), unit.bytes)
        };

        let mut out = Vec::new();
        let mut gap = false;
        let mut frame_lost = false;
        if unit_packets_len > MAX_PENDING_PACKETS_PER_UNIT || unit_bytes > MAX_PENDING_UNIT_BYTES {
            let _ = self.remove_pending_unit(ts);
            gap = true;
            frame_lost = true;
        }
        loop {
            let ready = self
                .pending
                .iter()
                .filter_map(|(&uts, u)| {
                    if !u.has_marker || u.packets.is_empty() {
                        return None;
                    }
                    let min_i = *u.packets.keys().next()?;
                    let contiguous = self.is_unit_contiguous(u);
                    let first = u.packets.values().next()?;
                    let last = u.packets.values().next_back()?;
                    if contiguous
                        && !is_continuation_fragment(&first.payload)
                        && has_valid_fragment_end(&first.payload, &last.payload)
                    {
                        Some((min_i, uts))
                    } else {
                        None
                    }
                })
                .min_by_key(|&(min_i, _)| min_i)
                .map(|(_, uts)| uts);
            let Some(uts) = ready else { break };
            if let Some(unit) = self.remove_pending_unit(uts) {
                let min_i = unit.packets.keys().next().copied().unwrap_or(0);
                let prev_emitted = self.last_emitted_idx;
                let mut emitted_key = false;
                if let Some((frame, unit_gap)) = self.assemble(unit, true) {
                    gap |= unit_gap;
                    if let Some(f) = frame {
                        emitted_key = f.key;
                        if !f.key && prev_emitted.is_some_and(|p| min_i > p + 2) {
                            frame_lost = true;
                        }
                        out.push(f);
                    } else if unit_gap {
                        frame_lost = true;
                    }
                }
                let stale: Vec<u32> = self
                    .pending
                    .iter()
                    .filter_map(|(&old_ts, old)| {
                        let old_max = *old.packets.keys().next_back()?;
                        if (emitted_key && old_max < min_i) || min_i > old_max.saturating_add(2) {
                            Some(old_ts)
                        } else {
                            None
                        }
                    })
                    .collect();
                for old_ts in stale {
                    if let Some(old) = self.remove_pending_unit(old_ts) {
                        let _ = self.assemble(old, false);
                        if !emitted_key {
                            gap = true;
                            frame_lost = true;
                        }
                    }
                }
            }
        }
        while self.pending.len() > MAX_PENDING_UNITS
            || self.pending_packets > MAX_PENDING_TOTAL_PACKETS
            || self.pending_bytes > MAX_PENDING_TOTAL_BYTES
        {
            let Some(oldest) = self
                .pending
                .iter()
                .filter_map(|(&uts, u)| u.packets.keys().next().map(|&m| (m, uts)))
                .min_by_key(|&(m, _)| m)
                .map(|(_, uts)| uts)
            else {
                break;
            };
            if let Some(unit) = self.remove_pending_unit(oldest) {
                gap = true;
                frame_lost = true;
                if let Some((Some(f), _)) = self.assemble(unit, false) {
                    out.push(f);
                }
            }
        }
        (out, gap, frame_lost)
    }

    fn assemble(
        &mut self,
        unit: PendingUnit,
        complete: bool,
    ) -> Option<(Option<VideoFrame>, bool)> {
        let min_i = *unit.packets.keys().next()?;
        let max_i = *unit.packets.keys().next_back()?;
        let contiguous = self.is_unit_contiguous(&unit);
        let first = unit.packets.values().next()?;
        let last = unit.packets.values().next_back()?;
        let is_hevc = matches!(first.payload_type, PT_HEVC | PT_HEVC_PARAM);
        let valid_start = !is_continuation_fragment(&first.payload);
        let valid_end = has_valid_fragment_end(&first.payload, &last.payload);
        let mut seq_gap = !complete || !contiguous || !valid_start || !valid_end;
        if let Some(prev) = self.last_emitted_idx
            && min_i > prev + 1
        {
            seq_gap = true;
        }
        self.last_emitted_idx = Some(self.last_emitted_idx.map_or(max_i, |p| p.max(max_i)));

        let mut raw = Vec::new();
        for pkt in unit.packets.into_values() {
            append_payload(&mut raw, &pkt.payload);
            if raw.len() > MAX_PENDING_UNIT_BYTES {
                return Some((None, true));
            }
        }
        if raw.is_empty() {
            return Some((None, seq_gap));
        }
        if is_hevc {
            self.cache_hevc_param_sets(&raw);
        } else {
            self.cache_param_sets(&raw);
        }
        if !contiguous || !valid_start || !valid_end || !complete {
            return Some((None, true));
        }
        let frame = if is_hevc {
            self.build_hevc_frame(&raw)
        } else {
            self.build_frame(&raw)
        };
        let need_pli = match &frame {
            Some(f) if f.key => false,
            _ => seq_gap,
        };
        Some((frame, need_pli))
    }

    fn cache_param_sets(&mut self, annexb: &[u8]) {
        for nal in split_annexb_nals(annexb) {
            if let Some(&hdr) = strip_prefix(&nal).first() {
                match hdr & 0x1f {
                    7 => self.last_sps = nal,
                    8 => self.last_pps = nal,
                    _ => {}
                }
            }
        }
    }

    fn cache_hevc_param_sets(&mut self, annexb: &[u8]) {
        for nal in split_annexb_nals(annexb) {
            if let Some(&hdr) = strip_prefix(&nal).first() {
                match (hdr >> 1) & 0x3f {
                    32 => self.last_hevc_vps = nal,
                    33 => self.last_hevc_sps = nal,
                    34 => self.last_hevc_pps = nal,
                    _ => {}
                }
            }
        }
    }

    fn build_hevc_frame(&self, raw: &[u8]) -> Option<VideoFrame> {
        let mut has_vcl = false;
        let mut has_irap = false;
        let mut has_vps = false;
        let mut has_sps = false;
        let mut has_pps = false;
        let mut nals = Vec::new();
        for nal in split_annexb_nals(raw) {
            let body = strip_prefix(&nal);
            let Some(&hdr) = body.first() else { continue };
            match (hdr >> 1) & 0x3f {
                16..=21 => {
                    has_vcl = true;
                    has_irap = true;
                }
                0..=9 => has_vcl = true,
                32 => has_vps = true,
                33 => has_sps = true,
                34 => has_pps = true,
                _ => {}
            }
            nals.push(nal);
        }
        if !has_vcl {
            return None;
        }
        let mut annexb = Vec::new();
        if has_irap {
            if !has_vps && !self.last_hevc_vps.is_empty() {
                annexb.extend_from_slice(&self.last_hevc_vps);
            }
            if !has_sps && !self.last_hevc_sps.is_empty() {
                annexb.extend_from_slice(&self.last_hevc_sps);
            }
            if !has_pps && !self.last_hevc_pps.is_empty() {
                annexb.extend_from_slice(&self.last_hevc_pps);
            }
        }
        for nal in nals {
            annexb.extend_from_slice(&nal);
        }
        Some(VideoFrame {
            annexb,
            key: has_irap,
            hevc: true,
        })
    }

    fn build_frame(&self, raw: &[u8]) -> Option<VideoFrame> {
        let mut has_vcl = false;
        let mut has_idr = false;
        let mut has_sps = false;
        let mut has_pps = false;
        let mut nals = Vec::new();
        for nal in split_annexb_nals(raw) {
            let body = strip_prefix(&nal);
            let Some(&hdr) = body.first() else { continue };
            let ntype = hdr & 0x1f;
            // Drop SVC NALs so standard H.264 decoders do not reject them.
            if matches!(ntype, 14 | 15 | 20) {
                continue;
            }
            match ntype {
                5 => {
                    has_vcl = true;
                    has_idr = true;
                }
                1..=4 => has_vcl = true,
                7 => has_sps = true,
                8 => has_pps = true,
                _ => {}
            }
            nals.push(nal);
        }
        if !has_vcl {
            return None;
        }
        let mut annexb = Vec::new();
        if has_idr {
            if !has_sps && !self.last_sps.is_empty() {
                annexb.extend_from_slice(&self.last_sps);
            }
            if !has_pps && !self.last_pps.is_empty() {
                annexb.extend_from_slice(&self.last_pps);
            }
        }
        for nal in nals {
            annexb.extend_from_slice(&nal);
        }
        Some(VideoFrame {
            annexb,
            key: has_idr,
            hevc: false,
        })
    }
}

fn append_payload(cur: &mut Vec<u8>, payload: &[u8]) {
    if payload.is_empty() {
        return;
    }
    if is_zrtc_fragment(payload) {
        let start = (payload[1] & 0x80) != 0;
        let body = &payload[2..];
        if body.is_empty() {
            return;
        }
        if start {
            if body.starts_with(&[0, 0, 0, 1]) || body.starts_with(&[0, 0, 1]) {
                cur.extend_from_slice(body);
            } else {
                cur.extend_from_slice(&[0, 0, 0, 1]);
                cur.extend_from_slice(body);
            }
        } else if !cur.is_empty() {
            cur.extend_from_slice(body);
        }
        return;
    }
    if payload.starts_with(&[0, 0, 0, 1]) || payload.starts_with(&[0, 0, 1]) {
        cur.extend_from_slice(payload);
        return;
    }
    let ntype = payload[0] & 0x1f;
    match ntype {
        28 if payload.len() >= 2 => {
            let fu = payload[1];
            let start = (fu & 0x80) != 0;
            let inner = fu & 0x1f;
            let body = &payload[2..];
            if start {
                if body.starts_with(&[0, 0, 0, 1]) || body.starts_with(&[0, 0, 1]) {
                    cur.extend_from_slice(body);
                } else {
                    cur.extend_from_slice(&[0, 0, 0, 1, (payload[0] & 0xe0) | inner]);
                    cur.extend_from_slice(body);
                }
            } else if !cur.is_empty() {
                cur.extend_from_slice(body);
            }
        }
        24 if payload.len() >= 3 => {
            let mut pos = 1;
            while pos + 2 <= payload.len() {
                let len = u16::from_be_bytes([payload[pos], payload[pos + 1]]) as usize;
                pos += 2;
                if len == 0 || pos + len > payload.len() {
                    break;
                }
                let nal = &payload[pos..pos + len];
                pos += len;
                cur.extend_from_slice(&[0, 0, 0, 1]);
                cur.extend_from_slice(nal);
            }
        }
        1..=23 => {
            cur.extend_from_slice(&[0, 0, 0, 1]);
            cur.extend_from_slice(payload);
        }
        _ => {}
    }
}

pub(crate) fn strip_prefix(nal: &[u8]) -> &[u8] {
    if nal.starts_with(&[0, 0, 0, 1]) {
        &nal[4..]
    } else if nal.starts_with(&[0, 0, 1]) {
        &nal[3..]
    } else {
        nal
    }
}

pub fn split_annexb_nals(buf: &[u8]) -> Vec<Vec<u8>> {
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
            let mut single = vec![0, 0, 0, 1];
            single.extend_from_slice(buf);
            vec![single]
        };
    }
    let mut out = Vec::with_capacity(starts.len());
    for (idx, &start) in starts.iter().enumerate() {
        let end = starts.get(idx + 1).copied().unwrap_or(buf.len());
        if end > start {
            out.push(buf[start..end].to_vec());
        }
    }
    out
}
