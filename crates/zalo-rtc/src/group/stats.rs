//! Instance-owned group call media statistics (`GroupCallStats`) replacing global statics.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

const MAX_TRACKED_SSRCS: usize = 64;

/// Per-`GroupManager` / per-session group call RX/TX and diagnostic counters.
#[derive(Debug, Default)]
pub struct GroupCallStats {
    pub rx_total: AtomicU64,
    pub rx_video: AtomicU64,
    pub rx_audio: AtomicU64,
    pub frames_pushed: AtomicU64,
    pub tx_audio: AtomicU64,
    pub tx_video: AtomicU64,
    pub tx_key: AtomicU64,
    pub rx_pli: AtomicU64,
    pub quality_log_n: AtomicU32,
    pub subscriber_log_n: AtomicU32,
    pub pkt_n: AtomicU32,
    pub gframe_log: AtomicU32,
    pub ssrc_overflow: AtomicU64,
    ssrcs: Mutex<HashMap<u32, u64>>,
    first_bytes: Mutex<HashMap<u8, u64>>,
}

impl GroupCallStats {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&self) {
        self.rx_total.store(0, Ordering::Relaxed);
        self.rx_video.store(0, Ordering::Relaxed);
        self.rx_audio.store(0, Ordering::Relaxed);
        self.frames_pushed.store(0, Ordering::Relaxed);
        self.tx_audio.store(0, Ordering::Relaxed);
        self.tx_video.store(0, Ordering::Relaxed);
        self.tx_key.store(0, Ordering::Relaxed);
        self.rx_pli.store(0, Ordering::Relaxed);
        self.quality_log_n.store(0, Ordering::Relaxed);
        self.subscriber_log_n.store(0, Ordering::Relaxed);
        self.pkt_n.store(0, Ordering::Relaxed);
        self.gframe_log.store(0, Ordering::Relaxed);
        self.ssrc_overflow.store(0, Ordering::Relaxed);
        if let Ok(mut map) = self.ssrcs.lock() {
            map.clear();
        }
        if let Ok(mut map) = self.first_bytes.lock() {
            map.clear();
        }
    }

    pub fn record_ssrc(&self, ssrc: u32) {
        if let Ok(mut map) = self.ssrcs.lock() {
            if let Some(count) = map.get_mut(&ssrc) {
                *count = count.saturating_add(1);
            } else if map.len() < MAX_TRACKED_SSRCS {
                map.insert(ssrc, 1);
            } else {
                self.ssrc_overflow.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub fn record_first_byte(&self, byte: u8) {
        if let Ok(mut map) = self.first_bytes.lock() {
            *map.entry(byte).or_insert(0) += 1;
        }
    }

    pub fn ssrcs_snapshot(&self) -> Vec<(u32, u64)> {
        let mut out: Vec<(u32, u64)> = self
            .ssrcs
            .lock()
            .map(|g| g.iter().map(|(k, v)| (*k, *v)).collect())
            .unwrap_or_default();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out
    }

    pub fn counts_snapshot(&self) -> (u64, u64, u64, u64) {
        (
            self.rx_total.load(Ordering::Relaxed),
            self.rx_video.load(Ordering::Relaxed),
            self.rx_audio.load(Ordering::Relaxed),
            self.frames_pushed.load(Ordering::Relaxed),
        )
    }

    pub fn format_summary(&self, secs: u64, relay_rx: u64) -> String {
        let cur = self.counts_snapshot();
        let mut ssrcs = self.ssrcs_snapshot();
        ssrcs.truncate(16);
        let overflow = self.ssrc_overflow.load(Ordering::Relaxed);
        format!(
            "[{secs}] gmedia rx={} video={} audio={} frames={} tx_a={} tx_v={} tx_k={} rx_pli={} relay_rx={} ssrcs={:?} overflow={overflow}",
            cur.0,
            cur.1,
            cur.2,
            cur.3,
            self.tx_audio.load(Ordering::Relaxed),
            self.tx_video.load(Ordering::Relaxed),
            self.tx_key.load(Ordering::Relaxed),
            self.rx_pli.load(Ordering::Relaxed),
            relay_rx,
            ssrcs,
        )
    }
}
