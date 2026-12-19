//! Media transport: RTP -> SRTP -> relay + P2P (plus inbound ROC tracking, deduplication, RTCP TWCC/SR/RR/PLI).
//!
//! Outbound uses own session (`requestcall.sessId`); inbound uses peer's `sessId`
//! (`answer.sessId`). Outbound SSRC on relay = `init.ssrc`, on P2P = own short uid;
//! inbound SSRC = peer's short uid (shared for both Audio PT 112 and Video PT 97/98).

mod recv;
mod rtcp;
mod send;
#[cfg(test)]
mod tests;

pub use rtcp::build_pli_packet;
pub(crate) use rtcp::ntp_now;

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use zalo_domain::config::ZaloCoreConfig;

use crate::error::Result;

use super::relay::RelayClient;
use super::rtp::{AUDIO_CLOCK, RtpPacketizer, VIDEO_CLOCK};
use super::srtp::SrtpKey;
use rtcp::{ReplayWindow, RocTracker, RxStats, TwccRecorder};

pub(super) const MAX_MULTI_SSRC_PEERS: usize = 64;
pub(super) const MAX_REPLAY_WINDOWS: usize = 128;
pub(super) const VIDEO_PACE_BURST: usize = 4;

struct PeerStreamState {
    roc: RocTracker,
    stats: RxStats,
    last_seen: Instant,
}

impl PeerStreamState {
    fn new(clock_hz: u32) -> Self {
        Self {
            roc: RocTracker::default(),
            stats: RxStats::new(clock_hz),
            last_seen: Instant::now(),
        }
    }
}

pub struct MediaTransport {
    relay: Arc<RelayClient>,
    relay_addr: SocketAddr,
    local: Mutex<SrtpKey>,
    remote: Mutex<Option<SrtpKey>>,
    remote_alt: Mutex<Option<SrtpKey>>,
    /// Candidate key list `(non_secret_label, key)` for auto-probing.
    rx_candidates: Mutex<Vec<(String, SrtpKey)>>,
    active_tag4: AtomicBool,
    ssrc_in: Mutex<Option<u32>>,
    multi_ssrc: AtomicBool,
    /// Optional group roster SSRC allowlist in `multi_ssrc` mode.
    allowed_ssrcs: Mutex<Option<HashSet<u32>>>,
    /// SSRC for media over relay = `init.ssrc`.
    ssrc_relay: u32,
    /// SSRC for P2P media / RTCP sender = own short uid.
    ssrc_p2p: u32,
    packetizer: Mutex<RtpPacketizer>,
    /// Per-`(is_video, ssrc)` RFC 3711 sliding replay window for P2P/Relay dedup and replay protection.
    replay_windows: Mutex<HashMap<(bool, u32), (ReplayWindow, Instant)>>,
    audio_rx_roc: Mutex<RocTracker>,
    peer_audio_roc: Mutex<HashMap<u32, PeerStreamState>>,
    video_rx_roc: Mutex<RocTracker>,
    peer_video_roc: Mutex<HashMap<u32, PeerStreamState>>,
    twcc: Mutex<TwccRecorder>,
    audio_rx_stats: Mutex<RxStats>,
    video_rx_stats: Mutex<RxStats>,
    peer_ssrc: AtomicU32,
    peer_video_ssrc: AtomicU32,
    tx_total: AtomicU32,
    rx_total: AtomicU32,
    tx_video_pkts: AtomicU32,
    rx_video_pkts: AtomicU32,
    rx_audio_second: AtomicU32,
    last_pli_at: Mutex<Option<Instant>>,
    last_rx_video_at: Mutex<Option<Instant>>,
    skipped_video_seqs: Mutex<VecDeque<u64>>,
    started_at: Instant,
    /// Count raw received packets (inbound diagnostics).
    dbg_seen: AtomicU32,
    /// Inbound diagnostic counters.
    rx_raw_pkts: AtomicU64,
    rx_drop_pt: AtomicU64,
    rx_drop_ssrc: AtomicU64,
    rx_drop_decrypt: AtomicU64,
    last_rx_diag: Mutex<String>,
    /// Group uses SRTP `aes_cm_128_null_auth` (no HMAC tag).
    null_auth: AtomicBool,
    /// Group: Zavi SFU uses `0x04` for audio and `0x0e` for video.
    group_stream_types: AtomicBool,
    /// Dedicated SFU RTCP port.
    rtcp_addr: Mutex<Option<SocketAddr>>,
    /// Group Zavi SFU plaintext audio toggle.
    plain_media: AtomicBool,
    /// Group video SRTP `srtpNoSeq` mode.
    video_noseq: AtomicBool,
    /// Group TX audio SRTP `audSrtpNoSeq = 1` mode.
    audio_noseq: AtomicBool,
}

pub(super) fn dbg(line: &str) {
    if !ZaloCoreConfig::from_env().debug_media {
        return;
    }
    super::debug_log::append_private_log("zalo-media-debug.log", line);
}

impl MediaTransport {
    /// `ssrc_p2p` = own short uid; `ssrc_relay` = `init.ssrc` (relay echo).
    pub fn new(
        relay: Arc<RelayClient>,
        relay_addr: SocketAddr,
        local_session: &str,
        ssrc_p2p: u32,
        ssrc_relay: u32,
    ) -> Result<Self> {
        let local = SrtpKey::from_session_blob(local_session)?;
        let audio_seq = rand::random::<u16>() & 0x3fff;
        // WIRE-PROTOCOL CONSTRAINT (`F-30054c58ab`): audio and video share `ssrc_relay` for ZRTC
        // routing and require contiguous per-stream `seq` starting at `roc = 0`. Offset `video_seq`
        // by `0x8000` (32,768 packets) instead of an independent 14-bit random to avoid early
        // AES-128-CTR IV collisions.
        let video_seq = audio_seq.wrapping_add(0x8000);
        Ok(Self {
            relay,
            relay_addr,
            local: Mutex::new(local),
            remote: Mutex::new(None),
            remote_alt: Mutex::new(None),
            rx_candidates: Mutex::new(Vec::new()),
            active_tag4: AtomicBool::new(false),
            ssrc_in: Mutex::new(None),
            multi_ssrc: AtomicBool::new(false),
            allowed_ssrcs: Mutex::new(None),
            ssrc_relay,
            ssrc_p2p,
            packetizer: Mutex::new(RtpPacketizer::new_split(
                ssrc_relay, audio_seq, video_seq, 1,
            )),
            replay_windows: Mutex::new(HashMap::new()),
            audio_rx_roc: Mutex::new(RocTracker::default()),
            peer_audio_roc: Mutex::new(HashMap::new()),
            video_rx_stats: Mutex::new(RxStats::new(VIDEO_CLOCK)),
            video_rx_roc: Mutex::new(RocTracker::default()),
            peer_video_roc: Mutex::new(HashMap::new()),
            twcc: Mutex::new(TwccRecorder::default()),
            audio_rx_stats: Mutex::new(RxStats::new(AUDIO_CLOCK)),
            peer_ssrc: AtomicU32::new(0),
            peer_video_ssrc: AtomicU32::new(0),
            tx_total: AtomicU32::new(0),
            rx_total: AtomicU32::new(0),
            tx_video_pkts: AtomicU32::new(0),
            rx_video_pkts: AtomicU32::new(0),
            rx_audio_second: AtomicU32::new(0),
            last_pli_at: Mutex::new(None),
            last_rx_video_at: Mutex::new(None),
            skipped_video_seqs: Mutex::new(VecDeque::with_capacity(64)),
            started_at: Instant::now(),
            dbg_seen: AtomicU32::new(0),
            rx_raw_pkts: AtomicU64::new(0),
            rx_drop_pt: AtomicU64::new(0),
            rx_drop_ssrc: AtomicU64::new(0),
            rx_drop_decrypt: AtomicU64::new(0),
            last_rx_diag: Mutex::new(String::new()),
            null_auth: AtomicBool::new(false),
            plain_media: AtomicBool::new(false),
            video_noseq: AtomicBool::new(false),
            audio_noseq: AtomicBool::new(false),
            rtcp_addr: Mutex::new(None),
            group_stream_types: AtomicBool::new(false),
        })
    }

    /// Enable tagless SRTP (`aes_cm_128_null_auth` policy) — used for group calls.
    pub fn enable_null_auth(&self) {
        self.null_auth.store(true, Ordering::Relaxed);
    }

    /// Use Zavi SFU stream types for group calls (`0x04` audio, `0x0e` video).
    pub fn enable_group_stream_types(&self) {
        self.group_stream_types.store(true, Ordering::Relaxed);
    }

    /// Enable 5-word video RTP extensions (ID 3/5/12/13) matching mobile clients.
    pub fn enable_group_video_ext(&self) {
        self.packetizer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .enable_group_video_ext();
    }

    /// Dedicated RTCP address (`callSetting.servers[*].rtcpaddr`).
    pub fn set_rtcp_addr(&self, addr: SocketAddr) {
        self.relay.set_rtcp_addr(addr);
        *self.rtcp_addr.lock().unwrap_or_else(|e| e.into_inner()) = Some(addr);
    }

    /// Restrict `multi_ssrc` receive paths to an explicit group roster of peer SSRCs.
    pub fn set_allowed_ssrcs(&self, ssrcs: impl IntoIterator<Item = u32>) {
        let set: HashSet<u32> = ssrcs.into_iter().filter(|&s| s != 0).collect();
        *self.allowed_ssrcs.lock().unwrap_or_else(|e| e.into_inner()) = Some(set);
    }

    pub(super) fn rtcp_target(&self) -> SocketAddr {
        self.rtcp_addr
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or(self.relay_addr)
    }

    /// Group call via Zavi SFU: voice RTP branch runs unencrypted by default (`plain_media`).
    pub fn enable_plain_media(&self) {
        self.plain_media.store(true, Ordering::Relaxed);
    }

    /// Enable group Zavi mode for **video**: `srtpNoSeq` SRTP (IV omits `seq`, no HMAC tag).
    pub fn enable_video_noseq(&self) {
        self.video_noseq.store(true, Ordering::Relaxed);
    }

    /// Enable group Zavi mode for **outbound audio**: `audSrtpNoSeq = 1` SRTP.
    pub fn enable_audio_noseq(&self) {
        self.audio_noseq.store(true, Ordering::Relaxed);
    }

    /// Register valid SRTP key candidates from `session` and `srtpKey` (if present) for auto-probing.
    pub fn register_session_candidates(&self, session: &str, extra_key: Option<&str>) {
        let mut cands = self.rx_candidates.lock().unwrap_or_else(|e| e.into_inner());
        let mut push_blob = |label: &str, blob: &str| {
            if let Ok(k) = SrtpKey::from_session_blob(blob) {
                cands.push((label.to_string(), k));
            }
            if let Ok(k) = SrtpKey::from_base64_blob(blob) {
                cands.push((format!("{label}_b64"), k));
            }
        };
        if let Some(ek) = extra_key.filter(|s| s.len() >= super::srtp::SESSION_KEY_LEN) {
            push_blob("srtp_key", ek);
        }
        if let Ok(k) = SrtpKey::from_base64_blob(session) {
            cands.push(("sess_b64".to_string(), k));
        }
        let b = session.as_bytes();
        if b.len() >= 60
            && let Ok(k) = SrtpKey::new(&b[30..60])
        {
            cands.push(("sess_off30".to_string(), k));
        }
        if b.len() >= 90
            && let Ok(k) = SrtpKey::new(&b[60..90])
        {
            cands.push(("sess_off60".to_string(), k));
        }
        if b.len() > 30
            && let Ok(k) = SrtpKey::new(&b[b.len() - 30..])
        {
            cands.push(("sess_tail30".to_string(), k));
        }
    }

    /// Set inbound key/SSRC from peer (1-to-1).
    pub fn set_remote(&self, remote_session: &str, ssrc_in: u32) -> Result<()> {
        let key = SrtpKey::from_session_blob(remote_session)?;
        *self.remote.lock().unwrap_or_else(|e| e.into_inner()) = Some(key);
        *self.remote_alt.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.ssrc_in.lock().unwrap_or_else(|e| e.into_inner()) = Some(ssrc_in);
        self.multi_ssrc.store(false, Ordering::Relaxed);
        if ssrc_in != 0 {
            self.peer_ssrc.store(ssrc_in, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Set fallback SRTP key (e.g. `remote_session` from `answer` event differing from initial `session`).
    pub fn set_remote_alt(&self, alt_session: &str) {
        if alt_session.len() >= super::srtp::SESSION_KEY_LEN
            && let Ok(key) = SrtpKey::from_session_blob(alt_session)
        {
            *self.remote_alt.lock().unwrap_or_else(|e| e.into_inner()) = Some(key);
        }
    }

    /// Enable multi-SSRC receive mode for group calls (each peer has a distinct SSRC with its own per-SSRC ROC).
    pub fn enable_multi_ssrc_remote(
        &self,
        primary_session_or_key: &str,
        fallback_session_or_key: Option<&str>,
    ) -> Result<()> {
        let key = SrtpKey::from_session_blob(primary_session_or_key)?;
        let alt = fallback_session_or_key
            .filter(|s| s.len() >= super::srtp::SESSION_KEY_LEN && *s != primary_session_or_key)
            .and_then(|s| SrtpKey::from_session_blob(s).ok());
        *self.remote.lock().unwrap_or_else(|e| e.into_inner()) = Some(key);
        *self.remote_alt.lock().unwrap_or_else(|e| e.into_inner()) = alt;
        *self.ssrc_in.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.multi_ssrc.store(true, Ordering::Relaxed);
        Ok(())
    }
}
