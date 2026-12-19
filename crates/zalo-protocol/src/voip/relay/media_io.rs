//! Relay/P2P media TX/RX, keepalives, `ReqForward` controls, and RTCP inspection for `RelayClient`.

use std::io;
use std::net::SocketAddr;
use std::sync::atomic::Ordering;
use std::time::Instant;

use super::p2p::MAX_P2P_CANDIDATES;
use super::{RelayClient, dbg};
use crate::voip::zrtc::{
    self, P2P_HEADER, RELAY_IN_HEADER, RELAY_OUT_HEADER, REQ_FWD_CAM_OFF, REQ_FWD_CAM_ON,
    REQ_FWD_PING, REQ_FWD_PONG, TYPE_AUDIO, TYPE_AUDIO_RTCP, TYPE_VIDEO, TYPE_VIDEO_RTCP,
    build_end_call_packet, build_req_forward, build_req_forward_camera, build_req_forward_cmd,
    build_req_forward_init, build_req_forward_status, parse_req_forward,
    parse_server_end_call_frame, wrap_relay,
};

impl RelayClient {
    /// In-call keepalive/echo — sends 3 copies every 2 s to the selected relay.
    pub fn send_keepalive(&self, ms: u32) -> io::Result<()> {
        let server = self
            .server
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "not handshaked"))?;
        let pkt = zrtc::build_keepalive(ms);
        for _ in 0..3 {
            let _ = self.sock.send_to(&pkt, server);
        }
        Ok(())
    }

    /// Stream registration / periodic Ping (`cmd=2, subCmd=1`) to the handshaked relay.
    pub fn send_stream_register(&self, session: &str) -> io::Result<()> {
        let server = self
            .server
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "not handshaked"))?;
        let id = self
            .stream_id
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "missing stream_id"))?;
        if id == [0, 0, 0, 0] {
            return Ok(());
        }
        let pkt = zrtc::build_stream_register(self.register_ssrc(), &id, session);
        let _ = self.sock.send_to(&pkt, server);
        Ok(())
    }

    /// Periodic ZRTC Ping for group calls (`Zavi` SFU, `cmd=0x33, subCmd=1`).
    pub fn send_group_zavi_ping(
        &self,
        call_id: u32,
        is_host: bool,
        session: &str,
        audio_on: bool,
        unmuted: bool,
        video: bool,
    ) -> io::Result<()> {
        let server = self
            .server
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "not handshaked"))?;
        let id = self
            .stream_id
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "missing stream_id"))?;
        if id == [0, 0, 0, 0] {
            return Ok(());
        }
        let cid = if call_id != 0 { call_id } else { self.call_id };
        let pkt = zrtc::build_group_ping_packet_video(
            self.register_ssrc(),
            &id,
            cid,
            is_host,
            session,
            audio_on,
            unmuted,
            video,
        );
        let _ = self.sock.send_to(&pkt, server);
        Ok(())
    }

    /// Send ZRTC `EndCall` (`cmd=3`) to the active relay on hangup.
    pub fn send_end_call(&self, call_id: u32) -> io::Result<()> {
        let Some(server) = self.server else {
            return Ok(());
        };
        let Some(id) = self.stream_id else {
            return Ok(());
        };
        if id == [0, 0, 0, 0] {
            return Ok(());
        }
        let cid = if call_id != 0 { call_id } else { self.call_id };
        let reg_ssrc = self.register_ssrc();
        let pkt = build_end_call_packet(reg_ssrc, &id, cid);
        for _ in 0..3 {
            let _ = self.sock.send_to(&pkt, server);
        }
        if let Some(own) = self.own_ssrc
            && own != 0
            && own != reg_ssrc
        {
            let own_pkt = build_end_call_packet(own, &id, cid);
            for _ in 0..2 {
                let _ = self.sock.send_to(&own_pkt, server);
            }
        }
        Ok(())
    }

    /// Send `ReqForward sub=7` (camera on) or `sub=8` (camera off) via relay.
    pub fn send_req_forward_camera(&self, cam_on: bool, reason: u32) -> io::Result<()> {
        let Some(server) = self.server else {
            return Ok(());
        };
        let Some(id) = self.stream_id else {
            return Ok(());
        };
        if id == [0, 0, 0, 0] {
            return Ok(());
        }
        let seq = self.fwd_seq.fetch_add(1, Ordering::Relaxed);
        let pkt = build_req_forward_camera(self.register_ssrc(), &id, seq, cam_on, reason);
        for _ in 0..2 {
            let _ = self.sock.send_to(&pkt, server);
        }
        Ok(())
    }

    /// Send `ReqForward 0x0d`: group call subscription/publish routing list.
    pub fn send_group_subscribers(
        &self,
        self_uid: u32,
        others: &[u32],
        include_self: bool,
        peer_mask: u8,
    ) -> io::Result<()> {
        let payload =
            zrtc::build_group_subscribers_payload(self_uid, others, include_self, peer_mask);
        self.send_req_forward_raw(0x0d, &payload)
    }

    /// Announce published video quality layers (`ReqForward cmd=0x20 sub=0x0c`).
    pub fn send_group_quality_config(&self, layers: &[(u8, u32, u16, u16)]) -> io::Result<()> {
        let payload = zrtc::build_group_quality_payload(layers);
        self.send_req_forward_raw(0x0c, &payload)
    }

    /// Group manual video control (`0x20/0x0a`).
    pub fn send_group_video_control(&self, extra: &str) -> io::Result<()> {
        let payload = zrtc::build_group_video_control_payload(extra);
        self.send_req_forward_raw(0x0a, &payload)
    }

    /// Group reference clock (`0x21/0x0f`).
    pub fn send_group_reference_clock(&self, a: u32, b: u32, c: u32) -> io::Result<()> {
        let payload = zrtc::build_group_reference_clock_payload(a, b, c);
        self.send_req_forward_raw_cmd(0x21, 0x0f, &payload)
    }

    /// Group multi-peer sync (`0x21/0x0e`).
    pub fn send_group_multi_sync(&self, a: u32, b: u32, c: u32) -> io::Result<()> {
        let payload = zrtc::build_group_multi_sync_payload(a, b, c);
        self.send_req_forward_raw_cmd(0x21, 0x0e, &payload)
    }

    pub fn send_req_forward_raw(&self, sub_cmd: u8, payload: &[u8]) -> io::Result<()> {
        self.send_req_forward_raw_cmd(0x20, sub_cmd, payload)
    }

    /// Send `ReqForward` with custom `cmd` (`0x20`/`0x21`).
    pub fn send_req_forward_raw_cmd(&self, cmd: u8, sub_cmd: u8, payload: &[u8]) -> io::Result<()> {
        let Some(server) = self.server else {
            return Ok(());
        };
        let Some(id) = self.stream_id else {
            return Ok(());
        };
        if id == [0, 0, 0, 0] {
            return Ok(());
        }
        let seq = self.fwd_seq.fetch_add(1, Ordering::Relaxed);
        let pkt = build_req_forward_cmd(self.register_ssrc(), &id, seq, cmd, sub_cmd, payload);
        {
            let head: String = pkt
                .iter()
                .take(48)
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join("");
            dbg(&format!(
                "SEND_FWD cmd={cmd:#04x} sub={sub_cmd:#04x} seq={seq} uid={} sid={} len={} payload={} head={head}",
                self.register_ssrc(),
                id.iter().map(|b| format!("{b:02x}")).collect::<String>(),
                payload.len(),
                payload
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            ));
        }
        for _ in 0..2 {
            let _ = self.sock.send_to(&pkt, server);
        }
        Ok(())
    }

    /// Send `ReqForward sub=8` (initialize 1-to-1 forwarding stream).
    pub fn send_req_forward_init(&self) -> io::Result<()> {
        let Some(server) = self.server else {
            return Ok(());
        };
        let Some(id) = self.stream_id else {
            return Ok(());
        };
        if id == [0, 0, 0, 0] {
            return Ok(());
        }
        let pkt = build_req_forward_init(self.register_ssrc(), &id);
        let _ = self.sock.send_to(&pkt, server);
        Ok(())
    }

    /// Send `ReqForward sub=10` every 1 s reporting received audio packet count.
    pub fn send_req_forward_status(&self, seq: u32, rx_per_second: u32) -> io::Result<()> {
        let Some(server) = self.server else {
            return Ok(());
        };
        let Some(id) = self.stream_id else {
            return Ok(());
        };
        if id == [0, 0, 0, 0] {
            return Ok(());
        }
        let next_seq = self.fwd_seq.fetch_add(1, Ordering::Relaxed).max(seq);
        self.fwd_seq
            .fetch_max(next_seq.wrapping_add(1), Ordering::Relaxed);
        let pkt = build_req_forward_status(self.register_ssrc(), &id, next_seq, rx_per_second);
        let _ = self.sock.send_to(&pkt, server);
        Ok(())
    }

    /// Send one compound RTCP packet (plaintext, `srtcp=0`) over both Relay and P2P.
    ///
    /// WIRE-PROTOCOL CONSTRAINT (`X-6a9110d9f1`): Official Zalo 1-on-1 and group call peers
    /// negotiate `"srtcp": 0` and exchange plaintext RTCP; inbound RTCP is hardened via strict
    /// UDP source-address validation (`self.server` / `self.rtcp_addr` / verified `p2p_peer`).
    pub fn send_rtcp(&self, video: bool, rtcp: &[u8], to: SocketAddr) -> io::Result<()> {
        if rtcp.is_empty() {
            return Ok(());
        }
        if let Some(id) = self.stream_id
            && id != [0, 0, 0, 0]
        {
            let relay_type = if video {
                TYPE_VIDEO_RTCP
            } else {
                TYPE_AUDIO_RTCP
            };
            let _ = self.sock.send_to(&wrap_relay(relay_type, &id, rtcp), to);
        }
        if let Some(peer) = self.p2p_peer() {
            let p2p_type = if video { 0x09 } else { 0x07 };
            let mut out = Vec::with_capacity(P2P_HEADER + rtcp.len());
            out.extend_from_slice(&[0x7f, 0x00, self.p2p_side]);
            out.extend_from_slice(&self.call_id.to_le_bytes());
            out.push(p2p_type);
            out.push(0x00);
            out.extend_from_slice(rtcp);
            let _ = self.sock.send_to(&out, peer);
        }
        Ok(())
    }

    /// Take the peer-hangup flag triggered by ZRTC `SERVER_REPLY cmd=3`.
    pub fn take_peer_ended(&self) -> bool {
        self.peer_ended.swap(false, Ordering::Relaxed)
    }

    /// Take the peer keyframe request flag (RTCP PLI/FIR).
    pub fn take_keyframe_request(&self) -> bool {
        self.keyframe_req.swap(false, Ordering::Relaxed)
    }

    /// Take peer camera on/off update from ZRTC `ReqForward` (`sub=7` -> `Some(true)`, `sub=8` -> `Some(false)`).
    pub fn take_peer_camera_state(&self) -> Option<bool> {
        match self.peer_cam_state.swap(0, Ordering::Relaxed) {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        }
    }

    /// Total valid packets received from peer (P2P / RTCP / SRTP media, excluding relay echoes).
    pub fn peer_rx_packets(&self) -> u64 {
        self.peer_rx_packets.load(Ordering::Relaxed)
    }

    /// Compact breakdown of received packets for diagnostics.
    pub fn rx_kind_summary(&self) -> String {
        let c = &self.p2p_kind_counts;
        format!(
            "p2p[01={} 02={} 04={} 06={} 07={} oth={}] relay_media={}",
            c[0].load(Ordering::Relaxed),
            c[1].load(Ordering::Relaxed),
            c[2].load(Ordering::Relaxed),
            c[3].load(Ordering::Relaxed),
            c[4].load(Ordering::Relaxed),
            c[5].load(Ordering::Relaxed),
            self.relay_media_rx.load(Ordering::Relaxed),
        )
    }

    /// Compute `(lsr, dlsr)` from the peer's latest Audio Sender Report for an RTCP RR/SR block.
    pub fn peer_audio_lsr(&self) -> (u32, u32) {
        let Some((lsr, at)) = *self.peer_audio_sr.lock().unwrap_or_else(|e| e.into_inner()) else {
            return (0, 0);
        };
        let dlsr = ((at.elapsed().as_millis() as u64) * 65_536 / 1000) as u32;
        (lsr, dlsr)
    }

    pub fn send_media(&self, stream_type: u8, srtp: &[u8], to: SocketAddr) -> io::Result<usize> {
        let _ = self.send_media_p2p(stream_type, srtp);
        self.send_media_relay(stream_type, srtp, to)
    }

    /// Send one media packet via relay (5-byte prefix + stream id).
    pub fn send_media_relay(
        &self,
        stream_type: u8,
        srtp: &[u8],
        to: SocketAddr,
    ) -> io::Result<usize> {
        let id = self
            .stream_id
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "not handshaked"))?;
        self.sock.send_to(&wrap_relay(stream_type, &id, srtp), to)
    }

    /// Send one media packet directly over P2P (9-byte prefix). Skipped if peer is unknown.
    pub fn send_media_p2p(&self, stream_type: u8, srtp: &[u8]) -> io::Result<()> {
        let Some(peer) = self.p2p_peer() else {
            return Ok(());
        };
        let p2p_type = match stream_type {
            TYPE_AUDIO => 0x06,
            TYPE_VIDEO => 0x08,
            other => other,
        };
        let mut out = Vec::with_capacity(P2P_HEADER + srtp.len());
        out.extend_from_slice(&[0x7f, 0x00, self.p2p_side]);
        out.extend_from_slice(&self.call_id.to_le_bytes());
        out.push(p2p_type);
        out.push(0x00);
        out.extend_from_slice(srtp);
        let _ = self.sock.send_to(&out, peer);
        Ok(())
    }

    fn strip_relay_rtcp(pkt: &[u8]) -> Option<&[u8]> {
        if pkt.len() >= RELAY_IN_HEADER + 8
            && (pkt[RELAY_IN_HEADER] >> 6) == 2
            && matches!(pkt[RELAY_IN_HEADER + 1], 200..=207)
        {
            Some(&pkt[RELAY_IN_HEADER..])
        } else if pkt.len() >= RELAY_OUT_HEADER + 8
            && (pkt[RELAY_OUT_HEADER] >> 6) == 2
            && matches!(pkt[RELAY_OUT_HEADER + 1], 200..=207)
        {
            Some(&pkt[RELAY_OUT_HEADER..])
        } else {
            None
        }
    }

    pub(super) fn on_audio_rtcp(&self, buf: &[u8]) {
        let mut o = 0usize;
        while o + 4 <= buf.len() {
            if (buf[o] >> 6) != 2 {
                return;
            }
            let len = (u16::from_be_bytes([buf[o + 2], buf[o + 3]]) as usize + 1) * 4;
            if o + len > buf.len() {
                return;
            }
            if buf[o + 1] == 200 && len >= 28 {
                let msw = u32::from_be_bytes([buf[o + 8], buf[o + 9], buf[o + 10], buf[o + 11]]);
                let lsw = u32::from_be_bytes([buf[o + 12], buf[o + 13], buf[o + 14], buf[o + 15]]);
                let lsr = ((msw & 0xffff) << 16) | (lsw >> 16);
                *self.peer_audio_sr.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some((lsr, Instant::now()));
            }
            o += len;
        }
    }

    pub(super) fn on_video_rtcp(&self, buf: &[u8]) {
        let mut o = 0usize;
        while o + 12 <= buf.len() {
            if (buf[o] >> 6) != 2 {
                return;
            }
            let len = (u16::from_be_bytes([buf[o + 2], buf[o + 3]]) as usize + 1) * 4;
            if o + len > buf.len() {
                return;
            }
            let fmt = buf[o] & 0x1f;
            if buf[o + 1] == 206 && (fmt == 1 || (fmt == 4 && len >= 16)) {
                self.keyframe_req.store(true, Ordering::Relaxed);
            }
            o += len;
        }
    }

    fn note_source(&self, from: SocketAddr, pkt: &[u8]) {
        let Some(&b0) = pkt.first() else {
            return;
        };
        let first = {
            let mut set = self.seen_srcs.lock().unwrap_or_else(|e| e.into_inner());
            set.len() < 24 && set.insert(from)
        };
        if first {
            let hex: String = pkt.iter().take(20).map(|b| format!("{b:02x}")).collect();
            let kind = if pkt.len() >= 9 && b0 == 0x7f && pkt[1] == 0x00 {
                format!("p2p type=0x{:02x}", pkt[7])
            } else {
                format!("relay prefix=0x{b0:02x}")
            };
            dbg(&format!("SRC {from} len={} {kind} head={hex}", pkt.len()));
        }
    }

    fn is_trusted_rtcp_source(&self, from: SocketAddr) -> bool {
        self.server == Some(from)
            || *self.rtcp_addr.lock().unwrap_or_else(|e| e.into_inner()) == Some(from)
    }

    /// Receive one packet: relay media (1-byte prefix), P2P media (9-byte prefix), or control/RTCP.
    pub fn recv_media<'a>(&self, buf: &'a mut [u8]) -> io::Result<Option<&'a [u8]>> {
        let (n, from) = self.sock.recv_from(buf)?;
        let pkt = &buf[..n];
        if pkt.is_empty() {
            return Ok(None);
        }
        self.note_source(from, pkt);
        if n > 9 && pkt[0] == 0x7f && pkt[1] == 0x00 {
            if !self.is_valid_p2p_packet(pkt, from) {
                return Ok(None);
            }
            self.peer_rx_packets.fetch_add(1, Ordering::Relaxed);
            let slot = match pkt[7] {
                0x01 => 0,
                0x02 => 1,
                0x04 => 2,
                0x06 => 3,
                0x07 => 4,
                _ => 5,
            };
            self.p2p_kind_counts[slot].fetch_add(1, Ordering::Relaxed);
            {
                let mut confirmed = self.p2p_confirmed.lock().unwrap_or_else(|e| e.into_inner());
                if confirmed.len() < MAX_P2P_CANDIDATES {
                    confirmed.insert(from);
                }
            }
            if matches!(pkt[7], 0x02 | 0x03 | 0x04 | 0x06 | 0x07 | 0x08 | 0x09) {
                self.p2p_bidirectional.store(true, Ordering::Relaxed);
                *self.last_p2p_rx.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
            }
            if (pkt[7] == 0x06 || pkt[7] == 0x08) && pkt[9] >> 6 == 2 {
                *self.p2p_peer.lock().unwrap_or_else(|e| e.into_inner()) = Some(from);
                return Ok(Some(&pkt[P2P_HEADER..]));
            }
            self.handle_p2p_control(pkt, from);
            return Ok(None);
        }
        if pkt[0] == TYPE_AUDIO_RTCP {
            if !self.is_trusted_rtcp_source(from) {
                return Ok(None);
            }
            self.peer_rx_packets.fetch_add(1, Ordering::Relaxed);
            if let Some(rtcp) = Self::strip_relay_rtcp(pkt) {
                self.on_audio_rtcp(rtcp);
            }
            return Ok(None);
        }
        if pkt[0] == TYPE_VIDEO_RTCP {
            if !self.is_trusted_rtcp_source(from) {
                return Ok(None);
            }
            self.peer_rx_packets.fetch_add(1, Ordering::Relaxed);
            if let Some(rtcp) = Self::strip_relay_rtcp(pkt) {
                self.on_video_rtcp(rtcp);
            }
            return Ok(None);
        }
        if let Some(fwd) = parse_req_forward(pkt) {
            let from_active = self.server == Some(from);
            let stream_matches = self
                .stream_id
                .is_some_and(|sid| sid != [0, 0, 0, 0] && fwd.stream_id == sid);
            if !from_active || !stream_matches {
                return Ok(None);
            }
            self.peer_rx_packets.fetch_add(1, Ordering::Relaxed);
            match fwd.sub_cmd {
                REQ_FWD_CAM_ON => {
                    self.peer_cam_state.store(1, Ordering::Relaxed);
                }
                REQ_FWD_CAM_OFF => {
                    self.peer_cam_state.store(2, Ordering::Relaxed);
                }
                REQ_FWD_PING => {
                    if let (Some(srv), Some(id)) = (self.server, self.stream_id)
                        && id != [0, 0, 0, 0]
                    {
                        let pong = build_req_forward(
                            self.register_ssrc(),
                            &id,
                            fwd.seq,
                            REQ_FWD_PONG,
                            &fwd.payload,
                        );
                        let _ = self.sock.send_to(&pong, srv);
                    }
                }
                _ => {}
            }
            return Ok(None);
        }
        if pkt[0] == 0x02 {
            if let Some((frame_sid, cid)) = parse_server_end_call_frame(pkt) {
                let from_active = self.server == Some(from);
                let stream_matches = self
                    .stream_id
                    .is_some_and(|sid| sid != [0, 0, 0, 0] && sid == frame_sid);
                let match_cid = self.call_id != 0 && cid == self.call_id;
                if from_active && stream_matches && match_cid {
                    self.peer_ended.store(true, Ordering::Relaxed);
                }
            }
            return Ok(None);
        }
        if pkt.len() >= 2 && pkt[0] == 0x01 && pkt[1] == 0x01 {
            return Ok(None);
        }
        if self.server != Some(from) {
            return Ok(None);
        }
        let media = zrtc::unwrap_relay_in(pkt);
        if media.is_some() {
            self.peer_rx_packets.fetch_add(1, Ordering::Relaxed);
            self.relay_media_rx.fetch_add(1, Ordering::Relaxed);
            let bit = 1u32 << (pkt[0].min(31));
            let prev = self.seen_media_types.fetch_or(bit, Ordering::Relaxed);
            if prev & bit == 0 {
                dbg(&format!("relay media type in: {:#04x}", pkt[0]));
            }
        }
        Ok(media)
    }
}
