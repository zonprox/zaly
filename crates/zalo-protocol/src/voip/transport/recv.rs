//! Inbound SRTP decryption, ROC tracking, key auto-probing, and deduplication for `MediaTransport`.

use std::sync::atomic::Ordering;
use std::time::Instant;

use zalo_domain::config::ZaloCoreConfig;

use crate::error::{Result, ZaloApiError};

use super::rtcp::ReplayWindow;
use super::{MAX_MULTI_SSRC_PEERS, MAX_REPLAY_WINDOWS, MediaTransport, PeerStreamState, dbg};
use crate::voip::rtp::{
    AUDIO_CLOCK, PT_H264, PT_H264_PARAM, PT_HEVC, PT_HEVC_PARAM, PT_OPUS, PT_VIDEO_STATS,
    RtpPacket, VIDEO_CLOCK, parse_rtp, parse_rtp_twcc_seq,
};
use crate::voip::srtp::SrtpKey;

struct DecryptFallbackProbe<'a> {
    key: &'a SrtpKey,
    srtp: &'a [u8],
    roc: u32,
    is_multi: bool,
    header_pt: u8,
    header_ssrc: u32,
    seen: u32,
    err: &'a ZaloApiError,
}

impl MediaTransport {
    fn unprotect_key(&self, key: &SrtpKey, srtp: &[u8], roc: u32) -> Result<Vec<u8>> {
        if self.null_auth.load(Ordering::Relaxed) {
            key.unprotect_unauth(srtp, roc)
        } else if self.active_tag4.load(Ordering::Relaxed) {
            key.unprotect_tag4(srtp, roc)
        } else {
            key.unprotect(srtp, roc)
        }
    }

    /// Summarize inbound SRTP diagnostics for periodic logging.
    pub fn rx_diag_summary(&self) -> String {
        let last = self
            .last_rx_diag
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        if last.is_empty() {
            format!(
                "rx_diag[raw={} drop_pt={} drop_ssrc={} drop_dec={}]",
                self.rx_raw_pkts.load(Ordering::Relaxed),
                self.rx_drop_pt.load(Ordering::Relaxed),
                self.rx_drop_ssrc.load(Ordering::Relaxed),
                self.rx_drop_decrypt.load(Ordering::Relaxed),
            )
        } else {
            format!(
                "rx_diag[raw={} drop_pt={} drop_ssrc={} drop_dec={} last={}]",
                self.rx_raw_pkts.load(Ordering::Relaxed),
                self.rx_drop_pt.load(Ordering::Relaxed),
                self.rx_drop_ssrc.load(Ordering::Relaxed),
                self.rx_drop_decrypt.load(Ordering::Relaxed),
                last,
            )
        }
    }

    /// Receive one SRTP-authenticated RTP media packet with `roc` (P2P + Relay deduplication).
    pub fn try_recv_packet_with_roc(&self) -> Result<Option<(RtpPacket, u32)>> {
        let mut buf = [0u8; 4096];
        let srtp = match self.relay.recv_media(&mut buf) {
            Ok(Some(s)) => s,
            Ok(None) => return Ok(None),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Ok(None);
            }
            Err(e) => return Err(ZaloApiError::Message(format!("relay recv: {e}"))),
        };
        let seen = self.dbg_seen.fetch_add(1, Ordering::Relaxed);
        self.rx_raw_pkts.fetch_add(1, Ordering::Relaxed);
        if seen < 40 {
            let hex: String = srtp.iter().take(16).map(|b| format!("{b:02x}")).collect();
            dbg(&format!("recv#{seen} len={} head={hex}", srtp.len()));
        }
        // Dump received SRTP packets for offline key/auth analysis when configured.
        if ZaloCoreConfig::from_env().dump_srtp && seen < 200 {
            let full: String = srtp.iter().map(|b| format!("{b:02x}")).collect();
            super::super::debug_log::append_private_log("zalo-srtp-in.log", &full);
        }
        if srtp.len() < 12 || srtp[0] >> 6 != 2 {
            return Ok(None);
        }
        let header_pt = srtp[1] & 0x7f;
        let header_seq = u16::from_be_bytes([srtp[2], srtp[3]]);
        let header_ts = u32::from_be_bytes([srtp[4], srtp[5], srtp[6], srtp[7]]);
        let header_ssrc = u32::from_be_bytes([srtp[8], srtp[9], srtp[10], srtp[11]]);

        let is_multi = self.multi_ssrc.load(Ordering::Relaxed);
        let expected_ssrc = *self.ssrc_in.lock().unwrap_or_else(|e| e.into_inner());
        if header_ssrc == 0
            || (self.ssrc_p2p != 0
                && expected_ssrc != Some(self.ssrc_p2p)
                && header_ssrc == self.ssrc_p2p)
            || (is_multi && self.ssrc_relay != 0 && header_ssrc == self.ssrc_relay)
            || (!is_multi
                && expected_ssrc != Some(self.ssrc_relay)
                && self.ssrc_relay != 0
                && header_ssrc == self.ssrc_relay)
        {
            self.rx_drop_ssrc.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut g) = self.last_rx_diag.lock() {
                *g = format!("self_echo_ssrc={header_ssrc}");
            }
            return Ok(None);
        }
        if is_multi
            && let Some(ref allowed) = *self.allowed_ssrcs.lock().unwrap_or_else(|e| e.into_inner())
            && !allowed.contains(&header_ssrc)
        {
            self.rx_drop_ssrc.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut g) = self.last_rx_diag.lock() {
                *g = format!("unauthorized_ssrc={header_ssrc}");
            }
            return Ok(None);
        }

        let is_media_pt = matches!(
            header_pt,
            PT_OPUS | 61 | 109 | PT_H264 | PT_H264_PARAM | PT_HEVC | PT_HEVC_PARAM
        );
        let is_video = matches!(
            header_pt,
            PT_H264 | PT_H264_PARAM | PT_HEVC | PT_HEVC_PARAM | PT_VIDEO_STATS
        );

        let roc = if is_video && is_multi {
            self.peer_video_roc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&header_ssrc)
                .map(|st| st.roc.estimate(header_seq))
                .unwrap_or(0)
        } else if is_video {
            self.video_rx_roc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .estimate(header_seq)
        } else if is_multi {
            self.peer_audio_roc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&header_ssrc)
                .map(|st| st.roc.estimate(header_seq))
                .unwrap_or(0)
        } else {
            self.audio_rx_roc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .estimate(header_seq)
        };

        let ext_idx = ((roc as u64) << 16) | (header_seq as u64);
        let replay_key = (is_video, header_ssrc);
        {
            let windows = self
                .replay_windows
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((w, _)) = windows.get(&replay_key)
                && !w.check(ext_idx)
            {
                return Ok(None);
            }
        }

        let primary_key = self
            .remote
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(key) = primary_key else {
            return Ok(None);
        };
        let plain = self.plain_media.load(Ordering::Relaxed);
        let video_noseq = matches!(header_pt, PT_H264 | PT_H264_PARAM | PT_HEVC | PT_HEVC_PARAM)
            && self.video_noseq.load(Ordering::Relaxed);
        let rtp = if video_noseq {
            match key.unprotect_noseq(srtp, roc) {
                Ok(r) => r,
                Err(e) => {
                    self.rx_drop_decrypt.fetch_add(1, Ordering::Relaxed);
                    let hl = SrtpKey::rtp_header_len(srtp).unwrap_or(0);
                    if let Ok(mut g) = self.last_rx_diag.lock() {
                        *g = format!(
                            "dec_fail_noseq(pt={header_pt},ssrc={header_ssrc},len={},hl={hl},roc={roc})",
                            srtp.len()
                        );
                    }
                    if seen < 40 {
                        dbg(&format!(
                            "recv#{seen} decrypt FAIL noseq (pt={header_pt} ssrc={header_ssrc} len={} hl={hl} roc={roc}): {e}",
                            srtp.len()
                        ));
                    }
                    return Ok(None);
                }
            }
        } else if plain && is_media_pt && !is_video {
            srtp.to_vec()
        } else if !is_media_pt {
            // Authenticate non-media packets (PT_VIDEO_STATS / TWCC) before mutating any transport state.
            if self.null_auth.load(Ordering::Relaxed) {
                self.rx_drop_pt.fetch_add(1, Ordering::Relaxed);
                return Ok(None);
            }
            match self.unprotect_key(&key, srtp, roc) {
                Ok(r) => r,
                Err(_) => {
                    let alt_key = self
                        .remote_alt
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone();
                    if (is_multi || self.rx_total.load(Ordering::Relaxed) == 0)
                        && let Some(ak) = alt_key
                        && let Ok(r) = self.unprotect_key(&ak, srtp, roc)
                    {
                        r
                    } else {
                        self.rx_drop_decrypt.fetch_add(1, Ordering::Relaxed);
                        if let Ok(mut g) = self.last_rx_diag.lock() {
                            *g = format!(
                                "dec_fail_nonmedia(pt={header_pt},ssrc={header_ssrc},roc={roc})"
                            );
                        }
                        return Ok(None);
                    }
                }
            }
        } else {
            match self.unprotect_key(&key, srtp, roc) {
                Ok(r) => r,
                Err(e) => {
                    let Some(r) = self.probe_decrypt_fallback(DecryptFallbackProbe {
                        key: &key,
                        srtp,
                        roc,
                        is_multi,
                        header_pt,
                        header_ssrc,
                        seen,
                        err: &e,
                    }) else {
                        return Ok(None);
                    };
                    r
                }
            }
        };

        // Commit replay protection only after authentication succeeds so forged packets cannot shift the window.
        {
            let now = Instant::now();
            let mut windows = self
                .replay_windows
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((w, ts)) = windows.get_mut(&replay_key) {
                if !w.check(ext_idx) {
                    return Ok(None);
                }
                w.accept(ext_idx);
                *ts = now;
            } else {
                if windows.len() >= MAX_REPLAY_WINDOWS
                    && let Some(stalest_key) = windows
                        .iter()
                        .min_by_key(|(_, (_, ts))| *ts)
                        .map(|(&k, _)| k)
                {
                    windows.remove(&stalest_key);
                }
                let mut w = ReplayWindow::default();
                w.accept(ext_idx);
                windows.insert(replay_key, (w, now));
            }
        }

        if !is_media_pt {
            let elapsed_ms = self.started_at.elapsed().as_secs_f64() * 1000.0;
            let mut recorded_twcc = false;
            if let Some(tw_seq) = parse_rtp_twcc_seq(&rtp) {
                if self.peer_ssrc.load(Ordering::Relaxed) == 0 {
                    self.peer_ssrc.store(header_ssrc, Ordering::Relaxed);
                }
                self.twcc
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .add(tw_seq, elapsed_ms);
                recorded_twcc = true;
            }
            if header_pt == PT_VIDEO_STATS {
                let matched_window = if is_multi {
                    let mut map = self
                        .peer_video_roc
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Some(st) = map.get_mut(&header_ssrc)
                        && st.stats.matches_seq_window(header_ssrc, header_seq, 64)
                    {
                        st.stats
                            .on_packet(header_ssrc, header_seq, header_ts, elapsed_ms);
                        st.roc.commit(header_seq, roc);
                        st.last_seen = Instant::now();
                        true
                    } else {
                        false
                    }
                } else {
                    let mut vstats = self
                        .video_rx_stats
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if vstats.matches_seq_window(header_ssrc, header_seq, 64) {
                        vstats.on_packet(header_ssrc, header_seq, header_ts, elapsed_ms);
                        drop(vstats);
                        self.video_rx_roc
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .commit(header_seq, roc);
                        true
                    } else {
                        false
                    }
                };
                if matched_window && let Ok(mut q) = self.skipped_video_seqs.lock() {
                    if q.len() >= 128 {
                        q.pop_front();
                    }
                    q.push_back(ext_idx);
                }
            }
            self.rx_drop_pt.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut g) = self.last_rx_diag.lock() {
                *g = if recorded_twcc {
                    format!("drop_pt={header_pt}(twcc)")
                } else {
                    format!("drop_pt={header_pt}")
                };
            }
            return Ok(None);
        }

        if !is_multi && !is_video && header_ssrc != 0 && expected_ssrc != Some(header_ssrc) {
            *self.ssrc_in.lock().unwrap_or_else(|e| e.into_inner()) = Some(header_ssrc);
            self.peer_ssrc.store(header_ssrc, Ordering::Relaxed);
            if let Ok(mut g) = self.last_rx_diag.lock() {
                *g = format!("learned_ssrc={header_ssrc}(exp={expected_ssrc:?})");
            }
        }

        let now = Instant::now();
        if is_video && is_multi {
            let mut map = self
                .peer_video_roc
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !map.contains_key(&header_ssrc)
                && map.len() >= MAX_MULTI_SSRC_PEERS
                && let Some(stalest_ssrc) = map
                    .iter()
                    .min_by_key(|(_, st)| st.last_seen)
                    .map(|(&s, _)| s)
            {
                map.remove(&stalest_ssrc);
            }
            let st = map
                .entry(header_ssrc)
                .or_insert_with(|| PeerStreamState::new(VIDEO_CLOCK));
            st.roc.commit(header_seq, roc);
            st.last_seen = now;
        } else if is_video {
            self.video_rx_roc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .commit(header_seq, roc);
        } else if is_multi {
            let mut map = self
                .peer_audio_roc
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !map.contains_key(&header_ssrc)
                && map.len() >= MAX_MULTI_SSRC_PEERS
                && let Some(stalest_ssrc) = map
                    .iter()
                    .min_by_key(|(_, st)| st.last_seen)
                    .map(|(&s, _)| s)
            {
                map.remove(&stalest_ssrc);
            }
            let st = map
                .entry(header_ssrc)
                .or_insert_with(|| PeerStreamState::new(AUDIO_CLOCK));
            st.roc.commit(header_seq, roc);
            st.last_seen = now;
        } else {
            self.audio_rx_roc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .commit(header_seq, roc);
        }

        let has_ext = (rtp[0] & 0x10) != 0;
        let p = parse_rtp(&rtp)?;
        if seen < 40 {
            dbg(&format!(
                "recv#{seen} decrypt ok ssrc={} pt={} seq={} roc={} m={} len={}",
                p.ssrc,
                p.payload_type,
                p.seq,
                roc,
                p.marker,
                p.payload.len()
            ));
        }

        let elapsed_ms = self.started_at.elapsed().as_secs_f64() * 1000.0;
        if self.peer_ssrc.load(Ordering::Relaxed) == 0 {
            self.peer_ssrc.store(p.ssrc, Ordering::Relaxed);
        }
        if has_ext {
            self.twcc
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .add(p.ext_counter, elapsed_ms);
        }
        if is_video {
            self.peer_video_ssrc.store(p.ssrc, Ordering::Relaxed);
            self.rx_video_pkts.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut g) = self.last_rx_video_at.lock() {
                *g = Some(now);
            }
            if is_multi {
                let mut map = self
                    .peer_video_roc
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(st) = map.get_mut(&p.ssrc) {
                    st.stats.on_packet(p.ssrc, p.seq, p.timestamp, elapsed_ms);
                    st.last_seen = now;
                }
            } else {
                self.video_rx_stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_packet(p.ssrc, p.seq, p.timestamp, elapsed_ms);
            }
        } else {
            self.rx_audio_second.fetch_add(1, Ordering::Relaxed);
            if is_multi {
                let mut map = self
                    .peer_audio_roc
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if let Some(st) = map.get_mut(&p.ssrc) {
                    st.stats.on_packet(p.ssrc, p.seq, p.timestamp, elapsed_ms);
                    st.last_seen = now;
                }
            } else {
                self.audio_rx_stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .on_packet(p.ssrc, p.seq, p.timestamp, elapsed_ms);
            }
        }
        self.rx_total.fetch_add(1, Ordering::Relaxed);

        Ok(Some((p, roc)))
    }

    fn probe_decrypt_fallback(&self, probe: DecryptFallbackProbe<'_>) -> Option<Vec<u8>> {
        let DecryptFallbackProbe {
            key,
            srtp,
            roc,
            is_multi,
            header_pt,
            header_ssrc,
            seen,
            err,
        } = probe;
        let alt_key = self
            .remote_alt
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        // In multi-SSRC group mode, speakers may legitimately use either the primary
        // or alternate configured key. Try only the configured authentication mode
        // (never downgrade to 32-bit tags or mutate shared local/remote keys).
        if is_multi {
            if let Some(ak) = alt_key
                && let Ok(r) = self.unprotect_key(&ak, srtp, roc)
            {
                return Some(r);
            }
            self.rx_drop_decrypt.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut g) = self.last_rx_diag.lock() {
                *g = format!("dec_fail(pt={header_pt},ssrc={header_ssrc},roc={roc})");
            }
            return None;
        }

        // Security lock: once at least one inbound packet has been authenticated in
        // 1-to-1 mode, lock the negotiated key and MAC tag length. Rejecting fallback
        // probing after lock prevents mid-call 32-bit MAC downgrade, DoS, and key hijacking.
        if self.rx_total.load(Ordering::Relaxed) > 0 {
            self.rx_drop_decrypt.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut g) = self.last_rx_diag.lock() {
                *g = format!("dec_fail_locked(pt={header_pt},ssrc={header_ssrc},roc={roc})");
            }
            return None;
        }

        // Initial packet negotiation (rx_total == 0):
        // 1) Prefer full-strength configured auth (80-bit HMAC-SHA1) on `remote_alt`.
        if let Some(ak) = alt_key.as_ref()
            && let Ok(r) = self.unprotect_key(ak, srtp, roc)
        {
            let tag4 = self.active_tag4.load(Ordering::Relaxed);
            *self.remote.lock().unwrap_or_else(|e| e.into_inner()) = Some(ak.clone());
            // Promote TX key only for an authenticated 80-bit `remote_alt` handshake match.
            if !tag4 && !self.null_auth.load(Ordering::Relaxed) {
                *self.local.lock().unwrap_or_else(|e| e.into_inner()) = ak.clone();
            }
            self.rx_candidates
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            let tag_n = if tag4 { 4 } else { 10 };
            if let Ok(mut g) = self.last_rx_diag.lock() {
                *g = format!("SRTP_LOCKED(remote_alt,tag={tag_n})");
            }
            dbg(&format!(
                "SRTP_LOCKED variant=remote_alt tag={tag_n} pt={header_pt} ssrc={header_ssrc}"
            ));
            return Some(r);
        }

        if !self.null_auth.load(Ordering::Relaxed) {
            let cands = self
                .rx_candidates
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();

            // 2) Try all remaining candidates with full 80-bit HMAC-SHA1 before any 32-bit fallback.
            let mut matched: Option<(String, SrtpKey, bool, Vec<u8>)> = None;
            for (label, ck) in &cands {
                if let Ok(r) = ck.unprotect(srtp, roc) {
                    matched = Some((label.clone(), ck.clone(), false, r));
                    break;
                }
            }

            // 3) Legacy mobile interop: 32-bit tag fallback only on packet #0 if all 80-bit checks failed.
            if matched.is_none() && !self.active_tag4.load(Ordering::Relaxed) {
                if let Ok(r) = key.unprotect_tag4(srtp, roc) {
                    matched = Some(("primary".to_string(), key.clone(), true, r));
                } else if let Some(ak) = alt_key.as_ref()
                    && let Ok(r) = ak.unprotect_tag4(srtp, roc)
                {
                    matched = Some(("remote_alt".to_string(), ak.clone(), true, r));
                } else {
                    for (label, ck) in &cands {
                        if let Ok(r) = ck.unprotect_tag4(srtp, roc) {
                            matched = Some((label.clone(), ck.clone(), true, r));
                            break;
                        }
                    }
                }
            }

            if let Some((label, ck, tag4, r)) = matched {
                // Never overwrite outbound `self.local` TX key from inbound fallback candidates
                // or 32-bit tag probes.
                *self.remote.lock().unwrap_or_else(|e| e.into_inner()) = Some(ck);
                self.active_tag4.store(tag4, Ordering::Relaxed);
                self.rx_candidates
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clear();
                let tag_n = if tag4 { 4 } else { 10 };
                if let Ok(mut g) = self.last_rx_diag.lock() {
                    *g = format!("SRTP_LOCKED({label},tag={tag_n})");
                }
                dbg(&format!(
                    "SRTP_LOCKED variant={label} tag={tag_n} pt={header_pt} ssrc={header_ssrc}"
                ));
                return Some(r);
            }
            self.rx_drop_decrypt.fetch_add(1, Ordering::Relaxed);
            let hl = SrtpKey::rtp_header_len(srtp).unwrap_or(0);
            if let Ok(mut g) = self.last_rx_diag.lock() {
                *g = format!(
                    "dec_fail(pt={header_pt},ssrc={header_ssrc},len={},hl={hl},roc={roc})",
                    srtp.len()
                );
            }
            if seen < 40 {
                dbg(&format!(
                    "recv#{seen} decrypt FAIL (pt={header_pt} ssrc={header_ssrc} len={} hl={hl} roc={roc}): {err}",
                    srtp.len()
                ));
            }
            return None;
        }
        self.rx_drop_decrypt.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut g) = self.last_rx_diag.lock() {
            *g = format!("dec_fail(pt={header_pt},ssrc={header_ssrc},roc={roc})");
        }
        None
    }

    /// Receive one SRTP-authenticated RTP media packet (P2P + Relay deduplication).
    pub fn try_recv_packet(&self) -> Result<Option<RtpPacket>> {
        Ok(self.try_recv_packet_with_roc()?.map(|(p, _)| p))
    }

    /// Receive one media payload `(payload_type, payload)` (backward-compatible).
    pub fn try_recv(&self) -> Result<Option<(u8, Vec<u8>)>> {
        Ok(self.try_recv_packet()?.map(|p| (p.payload_type, p.payload)))
    }
}
