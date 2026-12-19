//! RTCP builders, TWCC feedback recorder, ROC tracker, and RFC 3550 RX statistics.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const NTP_EPOCH_OFFSET: u64 = 2_208_988_800;
const MAX_TWCC_PACKETS: i64 = 400;
const MAX_TWCC_ARRIVALS: usize = 2048;
const MAX_TWCC_SEQ_JUMP: i64 = 4096;
const MAX_TWCC_BUILD_PACKETS: usize = 8;

/// RFC 3711 §3.3.2 128-packet sliding replay window over 48-bit extended RTP indices.
#[derive(Default)]
pub(super) struct ReplayWindow {
    initialized: bool,
    highest: u64,
    bitmap: u128,
}

impl ReplayWindow {
    pub(super) fn check(&self, index: u64) -> bool {
        if !self.initialized || index > self.highest {
            return true;
        }
        let delta = self.highest - index;
        if delta >= 128 {
            return false;
        }
        (self.bitmap & (1u128 << delta)) == 0
    }

    pub(super) fn accept(&mut self, index: u64) {
        if !self.initialized {
            self.initialized = true;
            self.highest = index;
            self.bitmap = 1;
        } else if index > self.highest {
            let delta = index - self.highest;
            if delta >= 128 {
                self.bitmap = 1;
            } else {
                self.bitmap = (self.bitmap << delta) | 1;
            }
            self.highest = index;
        } else {
            let delta = self.highest - index;
            if delta < 128 {
                self.bitmap |= 1u128 << delta;
            }
        }
    }
}

/// Track Rollover Counter (ROC) per RFC 3711 §3.3.1 for each individual RTP stream.
#[derive(Default)]
pub(super) struct RocTracker {
    initialized: bool,
    s_l: u16,
    roc: u32,
}

impl RocTracker {
    pub(super) fn estimate(&self, seq: u16) -> u32 {
        if !self.initialized {
            return 0;
        }
        if self.s_l < 0x8000 {
            if seq > self.s_l && (seq - self.s_l) > 0x8000 {
                self.roc.saturating_sub(1)
            } else {
                self.roc
            }
        } else if self.s_l > 0x8000 && seq < (self.s_l - 0x8000) {
            self.roc.wrapping_add(1)
        } else {
            self.roc
        }
    }

    pub(super) fn commit(&mut self, seq: u16, v: u32) {
        if !self.initialized {
            self.initialized = true;
            self.s_l = seq;
            self.roc = 0;
        } else if v == self.roc {
            if seq > self.s_l {
                self.s_l = seq;
            }
        } else if v == self.roc.wrapping_add(1) {
            self.roc = v;
            self.s_l = seq;
        }
    }
}

/// `tw_seq` recorder for building RTCP Transport-Wide Congestion Control (`PT 205, fmt 15`) packets.
#[derive(Default)]
pub(super) struct TwccRecorder {
    arrivals: BTreeMap<i64, i64>,
    top: Option<i64>,
    next: Option<i64>,
    fb_count: u8,
}

impl TwccRecorder {
    fn unwrap_seq(&self, seq: u16) -> i64 {
        let s = seq as i64;
        let Some(top) = self.top else {
            return s;
        };
        let mut u = s + (top - (top & 0xffff));
        if u - top > 0x8000 {
            u -= 0x1_0000;
        } else if top - u > 0x8000 {
            u += 0x1_0000;
        }
        u
    }

    pub(super) fn add(&mut self, seq: u16, elapsed_ms: f64) {
        let u = self.unwrap_seq(seq);
        let next = *self.next.get_or_insert(u);
        if u < next || self.arrivals.contains_key(&u) {
            return;
        }
        if u - next > MAX_TWCC_SEQ_JUMP || self.top.is_some_and(|t| u - t > MAX_TWCC_SEQ_JUMP) {
            return;
        }
        if self.arrivals.len() >= MAX_TWCC_ARRIVALS {
            return;
        }
        let q = (elapsed_ms * 4.0).round() as i64; // 250 us units
        self.arrivals.insert(u, q);
        if self.top.map(|t| u > t).unwrap_or(true) {
            self.top = Some(u);
        }
    }

    pub(super) fn build(&mut self, sender_ssrc: u32, media_ssrc: u32) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        while let (Some(base), Some(top)) = (self.next, self.top) {
            if top < base || out.len() >= MAX_TWCC_BUILD_PACKETS {
                break;
            }
            let Some((&first_present, _)) = self.arrivals.range(base..=top).next() else {
                self.next = Some(top + 1);
                break;
            };
            let base = first_present;
            let end = top.min(base + MAX_TWCC_PACKETS - 1);
            let first_q = self.arrivals[&base];
            let fb = self.fb_count;
            self.fb_count = self.fb_count.wrapping_add(1);
            out.push(encode_twcc(
                sender_ssrc,
                media_ssrc,
                base,
                end,
                first_q,
                &self.arrivals,
                fb,
            ));
            for s in base..=end {
                self.arrivals.remove(&s);
            }
            self.next = Some(end + 1);
        }
        out
    }

    #[cfg(test)]
    pub(super) fn arrivals_is_empty_for_test(&self) -> bool {
        self.arrivals.is_empty()
    }
}

fn encode_twcc(
    sender_ssrc: u32,
    media_ssrc: u32,
    base: i64,
    end: i64,
    first_q: i64,
    arrivals: &BTreeMap<i64, i64>,
    fb_count: u8,
) -> Vec<u8> {
    let count = (end - base + 1) as u16;
    let ref_units = first_q.div_euclid(256); // 64 ms units
    let mut prev_q = ref_units * 256;
    let mut symbols: Vec<u16> = Vec::with_capacity(count as usize);
    let mut deltas: Vec<i16> = Vec::with_capacity(count as usize);
    for s in base..=end {
        if let Some(&q) = arrivals.get(&s) {
            let d = q - prev_q;
            prev_q = q;
            if (0..=255).contains(&d) {
                symbols.push(1);
                deltas.push(d as i16);
            } else {
                symbols.push(2);
                deltas.push(d.clamp(-32768, 32767) as i16);
            }
        } else {
            symbols.push(0);
        }
    }

    let mut chunks: Vec<u16> = Vec::new();
    let mut i = 0usize;
    while i < symbols.len() {
        let mut run = 1usize;
        while i + run < symbols.len() && symbols[i + run] == symbols[i] && run < 0x1fff {
            run += 1;
        }
        if run >= 8 {
            chunks.push((symbols[i] << 13) | (run as u16));
            i += run;
            continue;
        }
        let mut v = 0xc000u16;
        for k in 0..7 {
            let sym = symbols.get(i + k).copied().unwrap_or(0);
            v |= sym << (12 - 2 * k);
        }
        chunks.push(v);
        i += 7;
    }

    let delta_bytes: usize = symbols
        .iter()
        .map(|&s| {
            if s == 1 {
                1
            } else if s == 2 {
                2
            } else {
                0
            }
        })
        .sum();
    let raw_len = 20 + 2 * chunks.len() + delta_bytes;
    let padded = (raw_len + 3) & !3;
    let mut b = vec![0u8; padded];
    b[0] = 0x8f; // V=2, FMT=15
    b[1] = 205; // RTPFB
    let words_minus_1 = ((padded / 4) - 1) as u16;
    b[2..4].copy_from_slice(&words_minus_1.to_be_bytes());
    b[4..8].copy_from_slice(&sender_ssrc.to_be_bytes());
    b[8..12].copy_from_slice(&media_ssrc.to_be_bytes());
    b[12..14].copy_from_slice(&((base as u16).to_be_bytes()));
    b[14..16].copy_from_slice(&count.to_be_bytes());
    let ru = (ref_units as u32) & 0x00ff_ffff;
    b[16] = ((ru >> 16) & 0xff) as u8;
    b[17] = ((ru >> 8) & 0xff) as u8;
    b[18] = (ru & 0xff) as u8;
    b[19] = fb_count;

    let mut o = 20usize;
    for c in chunks {
        b[o..o + 2].copy_from_slice(&c.to_be_bytes());
        o += 2;
    }
    let mut di = 0usize;
    for s in symbols {
        if s == 1 {
            b[o] = deltas[di] as u8;
            di += 1;
            o += 1;
        } else if s == 2 {
            b[o..o + 2].copy_from_slice(&deltas[di].to_be_bytes());
            di += 1;
            o += 2;
        }
    }
    b
}

#[derive(Clone, Copy)]
pub(super) struct ReportBlock {
    ssrc: u32,
    fraction_lost: u8,
    cum_lost: i32,
    ext_high_seq: u32,
    jitter: u32,
    lsr: u32,
    dlsr: u32,
}

impl ReportBlock {
    fn write_into(&self, out: &mut [u8]) {
        out[0..4].copy_from_slice(&self.ssrc.to_be_bytes());
        out[4] = self.fraction_lost;
        let cl = self.cum_lost.clamp(-0x80_0000, 0x7f_ffff);
        out[5] = ((cl >> 16) & 0xff) as u8;
        out[6] = ((cl >> 8) & 0xff) as u8;
        out[7] = (cl & 0xff) as u8;
        out[8..12].copy_from_slice(&self.ext_high_seq.to_be_bytes());
        out[12..16].copy_from_slice(&self.jitter.to_be_bytes());
        out[16..20].copy_from_slice(&self.lsr.to_be_bytes());
        out[20..24].copy_from_slice(&self.dlsr.to_be_bytes());
    }
}

/// Inbound stream quality statistics per RFC 3550 (for RTCP SR/RR).
pub(super) struct RxStats {
    clock_hz: f64,
    started: bool,
    ssrc: u32,
    base_seq: u16,
    max_seq: u16,
    cycles: u64,
    received: u64,
    expected_prior: u64,
    received_prior: u64,
    jitter: f64,
    transit: Option<f64>,
    seen: HashSet<u64>,
    seen_order: VecDeque<u64>,
}

impl RxStats {
    pub(super) fn new(clock_hz: u32) -> Self {
        Self {
            clock_hz: clock_hz as f64,
            started: false,
            ssrc: 0,
            base_seq: 0,
            max_seq: 0,
            cycles: 0,
            received: 0,
            expected_prior: 0,
            received_prior: 0,
            jitter: 0.0,
            transit: None,
            seen: HashSet::with_capacity(512),
            seen_order: VecDeque::with_capacity(512),
        }
    }

    pub(super) fn matches_seq_window(&self, ssrc: u32, seq: u16, window: u16) -> bool {
        if !self.started || self.ssrc != ssrc {
            return false;
        }
        let fwd = seq.wrapping_sub(self.max_seq);
        let bwd = self.max_seq.wrapping_sub(seq);
        fwd <= window || bwd <= window
    }

    pub(super) fn on_packet(&mut self, ssrc: u32, seq: u16, ts: u32, elapsed_ms: f64) {
        if !self.started {
            self.started = true;
            self.ssrc = ssrc;
            self.base_seq = seq;
            self.max_seq = seq;
        } else {
            let d = seq.wrapping_sub(self.max_seq);
            if d != 0 && d < 0x8000 {
                if seq < self.max_seq {
                    self.cycles += 0x1_0000;
                }
                self.max_seq = seq;
            }
        }
        let ext = self.cycles + seq as u64;
        if !self.seen.insert(ext) {
            return;
        }
        self.seen_order.push_back(ext);
        if self.seen_order.len() > 512
            && let Some(old) = self.seen_order.pop_front()
        {
            self.seen.remove(&old);
        }
        self.received += 1;
        let arrival = (elapsed_ms * self.clock_hz) / 1000.0;
        let transit = arrival - (ts as f64);
        if let Some(prev) = self.transit {
            let dd = (transit - prev).abs();
            self.jitter += (dd - self.jitter) / 16.0;
        }
        self.transit = Some(transit);
    }

    pub(super) fn block(&mut self, lsr: u32, dlsr: u32) -> Option<ReportBlock> {
        if !self.started {
            return None;
        }
        let ext_high = self.cycles + self.max_seq as u64;
        let expected = ext_high.saturating_sub(self.base_seq as u64) + 1;
        let lost = (expected as i64) - (self.received as i64);
        let exp_int = (expected as i64) - (self.expected_prior as i64);
        let rec_int = (self.received as i64) - (self.received_prior as i64);
        self.expected_prior = expected;
        self.received_prior = self.received;
        let lost_int = exp_int - rec_int;
        let fraction = if exp_int <= 0 || lost_int <= 0 {
            0
        } else {
            ((lost_int * 256) / exp_int).min(255) as u8
        };
        Some(ReportBlock {
            ssrc: self.ssrc,
            fraction_lost: fraction,
            cum_lost: lost.clamp(-0x80_0000, 0x7f_ffff) as i32,
            ext_high_seq: ext_high as u32,
            jitter: self.jitter.round().max(0.0) as u32,
            lsr,
            dlsr,
        })
    }
}

/// 64-bit NTP `(msw, lsw)` of the current instant — shared between RTCP `PT 200`
/// and group RTP extension `ID 13`.
pub(crate) fn ntp_now() -> (u32, u32) {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    let msw = (dur.as_secs() + NTP_EPOCH_OFFSET) as u32;
    let lsw = (((dur.subsec_millis() as u64) * 4_294_967_296) / 1000) as u32;
    (msw, lsw)
}

fn build_sdes(ssrc: u32) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[0] = 0x81;
    b[1] = 202;
    b[2..4].copy_from_slice(&2u16.to_be_bytes());
    b[4..8].copy_from_slice(&ssrc.to_be_bytes());
    b[8] = 1; // Empty CNAME + end-of-list
    b
}

pub(super) fn build_sr_compound(
    ssrc: u32,
    rtp_ts: u32,
    packets: u32,
    octets: u32,
    blk: Option<ReportBlock>,
) -> Vec<u8> {
    let rc = usize::from(blk.is_some());
    let sr_len = 28 + 24 * rc;
    let mut out = vec![0u8; sr_len + 12];
    out[0] = 0x80 | (rc as u8);
    out[1] = 200;
    out[2..4].copy_from_slice(&(((sr_len / 4) - 1) as u16).to_be_bytes());
    out[4..8].copy_from_slice(&ssrc.to_be_bytes());
    let (msw, lsw) = ntp_now();
    out[8..12].copy_from_slice(&msw.to_be_bytes());
    out[12..16].copy_from_slice(&lsw.to_be_bytes());
    out[16..20].copy_from_slice(&rtp_ts.to_be_bytes());
    out[20..24].copy_from_slice(&packets.to_be_bytes());
    out[24..28].copy_from_slice(&octets.to_be_bytes());
    if let Some(b) = blk {
        b.write_into(&mut out[28..52]);
    }
    out[sr_len..sr_len + 12].copy_from_slice(&build_sdes(ssrc));
    out
}

pub(super) fn build_rr_compound(ssrc: u32, blk: ReportBlock) -> Vec<u8> {
    let rr_len = 8 + 24;
    let mut out = vec![0u8; rr_len + 12];
    out[0] = 0x81;
    out[1] = 201;
    out[2..4].copy_from_slice(&(((rr_len / 4) - 1) as u16).to_be_bytes());
    out[4..8].copy_from_slice(&ssrc.to_be_bytes());
    blk.write_into(&mut out[8..32]);
    out[rr_len..rr_len + 12].copy_from_slice(&build_sdes(ssrc));
    out
}

pub fn build_pli_packet(sender_ssrc: u32, media_ssrc: u32) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[0] = 0x81;
    b[1] = 206;
    b[2..4].copy_from_slice(&2u16.to_be_bytes());
    b[4..8].copy_from_slice(&sender_ssrc.to_be_bytes());
    b[8..12].copy_from_slice(&media_ssrc.to_be_bytes());
    b
}

/// RTCP BYE (RFC 3550 §6.6, PT=203, SC=1, length=1 word = 8 bytes).
pub(super) fn build_rtcp_bye(ssrc: u32) -> [u8; 8] {
    let mut b = [0u8; 8];
    b[0] = 0x81;
    b[1] = 203;
    b[2..4].copy_from_slice(&1u16.to_be_bytes());
    b[4..8].copy_from_slice(&ssrc.to_be_bytes());
    b
}
