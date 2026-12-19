//! Outbound RTP/SRTP and RTCP transmission methods for `MediaTransport`.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::error::{Result, ZaloApiError};

use super::rtcp::{build_pli_packet, build_rr_compound, build_rtcp_bye, build_sr_compound};
use super::{MediaTransport, VIDEO_PACE_BURST, dbg};
use crate::voip::zrtc::{TYPE_AUDIO, TYPE_VIDEO};

impl MediaTransport {
    fn protect(&self, rtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        let local = self.local.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if self.null_auth.load(Ordering::Relaxed) {
            local.protect_unauth(rtp, roc)
        } else if self.active_tag4.load(Ordering::Relaxed) {
            local.protect_tag4(rtp, roc)
        } else {
            local.protect(rtp, roc)
        }
    }

    /// Rewrite SSRC in the RTP header (bytes 8..12, big-endian).
    fn with_ssrc(mut rtp: Vec<u8>, ssrc: u32) -> Vec<u8> {
        if rtp.len() >= 12 {
            rtp[8..12].copy_from_slice(&ssrc.to_be_bytes());
        }
        rtp
    }

    /// Send 1 RTP packet with its corresponding ROC over both paths: relay and P2P (if open).
    fn send_both(
        &self,
        stream_type: u8,
        rtp: Vec<u8>,
        roc: u32,
        label: &str,
        noseq: bool,
    ) -> Result<()> {
        let plain = self.plain_media.load(Ordering::Relaxed);
        let relay_srtp = if plain && !noseq {
            Self::with_ssrc(rtp.clone(), self.ssrc_relay)
        } else if noseq {
            self.protect_noseq(&Self::with_ssrc(rtp.clone(), self.ssrc_relay), roc)?
        } else {
            self.protect(&Self::with_ssrc(rtp.clone(), self.ssrc_relay), roc)?
        };
        self.relay
            .send_media_relay(stream_type, &relay_srtp, self.relay_addr)
            .map_err(|e| ZaloApiError::Message(format!("relay send {label}: {e}")))?;

        if self.relay.p2p_peer().is_some() {
            let p2p_srtp = if plain && !noseq {
                Self::with_ssrc(rtp, self.ssrc_p2p)
            } else if noseq {
                self.protect_noseq(&Self::with_ssrc(rtp, self.ssrc_p2p), roc)?
            } else {
                self.protect(&Self::with_ssrc(rtp, self.ssrc_p2p), roc)?
            };
            let _ = self.relay.send_media_p2p(stream_type, &p2p_srtp);
        }
        self.tx_total.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    /// Encrypt using group video mode (`srtpNoSeq`: IV omits `seq`, no tag).
    fn protect_noseq(&self, rtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        let local = self.local.lock().unwrap_or_else(|e| e.into_inner()).clone();
        local.protect_noseq(rtp, roc)
    }

    pub fn send_audio(&self, opus: &[u8]) -> Result<()> {
        let (rtp, roc) = self
            .packetizer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .audio_with_roc(opus);
        let ty = if self.group_stream_types.load(Ordering::Relaxed) {
            0x04
        } else {
            TYPE_AUDIO
        };
        let noseq = self.audio_noseq.load(Ordering::Relaxed);
        self.send_both(ty, rtp, roc, "audio", noseq)
    }

    /// Send one H.264 Annex-B access unit with original `capture_us` and smooth micro-pacing.
    pub fn send_video_annexb_at_us(
        &self,
        annexb: &[u8],
        key: bool,
        capture_us: Option<u64>,
    ) -> Result<()> {
        let elapsed_ms = self.started_at.elapsed().as_millis() as u64;
        let packets = self
            .packetizer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .video_annexb_at_us(annexb, key, capture_us, Some(elapsed_ms));
        for (i, (rtp, roc)) in packets.into_iter().enumerate() {
            if i > 0 && i % VIDEO_PACE_BURST == 0 {
                std::thread::sleep(Duration::from_micros(250));
            }
            let ty = if self.group_stream_types.load(Ordering::Relaxed) {
                0x0e
            } else {
                TYPE_VIDEO
            };
            static TX_VIDEO_DBG: AtomicU32 = AtomicU32::new(0);
            let n = TX_VIDEO_DBG.fetch_add(1, Ordering::Relaxed);
            if n < 6 {
                let head: String = rtp
                    .iter()
                    .take(24)
                    .map(|b| format!("{b:02x}"))
                    .collect::<Vec<_>>()
                    .join("");
                dbg(&format!(
                    "SEND_VIDEO ty={ty:#04x} len={} key={key} ssrc_relay={} head={head}",
                    rtp.len(),
                    self.ssrc_relay
                ));
            }
            let noseq = self.video_noseq.load(Ordering::Relaxed);
            self.send_both(ty, rtp, roc, "video", noseq)?;
            self.tx_video_pkts.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Send one H.264 Annex-B access unit (keyframe PT 98 / delta PT 97) with burst pacing.
    pub fn send_video_annexb(&self, annexb: &[u8], key: bool) -> Result<()> {
        self.send_video_annexb_at_us(annexb, key, None)
    }

    /// Send `PT 100` video stats packet (~2 packets/s while camera is on).
    pub fn send_video_stats(&self, capture_us: u64, payload: &[u8]) -> Result<()> {
        let (rtp, roc) = self
            .packetizer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .video_stats(capture_us, payload);
        let ty = if self.group_stream_types.load(Ordering::Relaxed) {
            0x0e
        } else {
            TYPE_VIDEO
        };
        self.send_both(ty, rtp, roc, "video-stats", false)
    }

    /// Send H.264 video frame compatible with the `zalo-media` encoder.
    pub fn send_video_frame(&self, nals: &[Vec<u8>]) -> Result<()> {
        let mut annexb = Vec::new();
        let mut key = false;
        for nal in nals {
            if nal.is_empty() {
                continue;
            }
            let raw = if nal.starts_with(&[0, 0, 0, 1]) {
                &nal[4..]
            } else if nal.starts_with(&[0, 0, 1]) {
                &nal[3..]
            } else {
                nal.as_slice()
            };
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
        self.send_video_annexb(&annexb, key)
    }

    /// Get audio packet count received over the past 1-second interval (for `ReqForward sub=10`).
    pub fn take_rx_audio_second(&self) -> u32 {
        self.rx_audio_second.swap(0, Ordering::Relaxed)
    }

    /// Total `(rx_video_pkt, tx_video_pkt)` for the call.
    pub fn video_stats(&self) -> (u32, u32) {
        (
            self.rx_video_pkts.load(Ordering::Relaxed),
            self.tx_video_pkts.load(Ordering::Relaxed),
        )
    }

    /// Whether at least one valid RTP video packet has been received from the peer.
    pub fn has_rx_video(&self) -> bool {
        self.rx_video_pkts.load(Ordering::Relaxed) > 0
    }

    /// Silence duration since the last valid RTP video packet (`None` if none received yet).
    pub fn rx_video_idle_for(&self) -> Option<Duration> {
        self.last_rx_video_at
            .lock()
            .ok()
            .and_then(|g| g.map(|t| t.elapsed()))
    }

    /// Get `(roc << 16) | seq` indices of `PT 100` packets sharing the `video_seq` space.
    pub fn take_video_skipped_seqs(&self) -> Vec<u64> {
        let Ok(mut q) = self.skipped_video_seqs.lock() else {
            return Vec::new();
        };
        q.drain(..).collect()
    }

    /// Total `(rx_total_pkt, tx_total_pkt)` for the call (for signal `406 logendcall`).
    pub fn stats(&self) -> (u32, u32) {
        (
            self.rx_total.load(Ordering::Relaxed),
            self.tx_total.load(Ordering::Relaxed),
        )
    }

    /// Send RTCP TWCC packets (`PT 205, fmt 15`) for all RTP packets received since the previous call.
    pub fn send_twcc(&self) {
        let peer_ssrc = self.peer_ssrc.load(Ordering::Relaxed);
        if peer_ssrc == 0 {
            return;
        }
        let pkts = self
            .twcc
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .build(self.ssrc_p2p, peer_ssrc);
        for pkt in pkts {
            let _ = self.relay.send_rtcp(false, &pkt, self.rtcp_target());
        }
    }

    /// Send **video**-only RTCP reports (`0x0f`).
    pub fn send_video_rtcp(&self) {
        let vid_tx = self
            .packetizer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .video_sender_stats();
        let video_blk = if self.multi_ssrc.load(Ordering::Relaxed) {
            self.peer_video_roc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values_mut()
                .max_by_key(|st| st.last_seen)
                .and_then(|st| st.stats.block(0, 0))
        } else {
            self.video_rx_stats
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .block(0, 0)
        };
        if let Some((v_ts, v_pkts, v_oct)) = vid_tx {
            let video_compound = build_sr_compound(self.ssrc_p2p, v_ts, v_pkts, v_oct, video_blk);
            let _ = self
                .relay
                .send_rtcp(true, &video_compound, self.rtcp_target());
        } else if let Some(v_blk) = video_blk {
            let video_compound = build_rr_compound(self.ssrc_p2p, v_blk);
            let _ = self
                .relay
                .send_rtcp(true, &video_compound, self.rtcp_target());
        }
    }

    /// Send periodic RTCP reports (~1 s interval): Audio SR + SDES and Video SR/RR + SDES.
    pub fn send_rtcp_reports(&self) {
        let (rtp_ts, tx_pkts, tx_octets) = self
            .packetizer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .audio_sender_stats();
        let (lsr, dlsr) = self.relay.peer_audio_lsr();
        let audio_blk = self
            .audio_rx_stats
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .block(lsr, dlsr);
        let audio_compound =
            build_sr_compound(self.ssrc_p2p, rtp_ts, tx_pkts, tx_octets, audio_blk);
        let _ = self
            .relay
            .send_rtcp(false, &audio_compound, self.rtcp_target());
        self.send_video_rtcp();
    }

    /// Send RTCP PLI (`PT 206, fmt 1`) requesting a new H.264 keyframe from the peer (rate-limited).
    pub fn send_pli(&self) {
        let v_ssrc = self.peer_video_ssrc.load(Ordering::Relaxed);
        let peer_ssrc = if v_ssrc != 0 {
            v_ssrc
        } else {
            self.peer_ssrc.load(Ordering::Relaxed)
        };
        if peer_ssrc == 0 {
            return;
        }
        {
            let mut last = self.last_pli_at.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(t) = *last
                && t.elapsed() < Duration::from_millis(600)
            {
                return;
            }
            *last = Some(Instant::now());
        }
        let pli = build_pli_packet(self.ssrc_p2p, peer_ssrc);
        let _ = self.relay.send_rtcp(true, &pli, self.rtcp_target());
    }

    /// Send RTCP BYE (`PT 203`) on both Audio and Video channels on hangup.
    pub fn send_bye(&self) {
        for ssrc in [self.ssrc_p2p, self.ssrc_relay] {
            if ssrc == 0 {
                continue;
            }
            let bye = build_rtcp_bye(ssrc);
            let _ = self.relay.send_rtcp(false, &bye, self.relay_addr);
            let _ = self.relay.send_rtcp(true, &bye, self.relay_addr);
            if self.ssrc_relay == self.ssrc_p2p {
                break;
            }
        }
    }
}
