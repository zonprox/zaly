//! P2P hole-punching, STUN reflexive address discovery, and P2P control handlers for `RelayClient`.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::{RelayClient, dbg};

pub(super) const MAX_P2P_CANDIDATES: usize = 16;

fn is_valid_p2p_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !ip.is_broadcast()
        && octets[0] != 0
        && octets[0] < 240
}

pub(super) fn is_valid_p2p_addr(addr: &SocketAddr) -> bool {
    if addr.port() == 0 {
        return false;
    }
    match addr.ip() {
        IpAddr::V4(v4) => is_valid_p2p_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_valid_p2p_ipv4(v4);
            }
            !v6.is_loopback()
                && !v6.is_unspecified()
                && !v6.is_multicast()
                && !v6.is_unicast_link_local()
        }
    }
}

impl RelayClient {
    pub fn set_p2p_peer(&self, addr: SocketAddr) {
        if !is_valid_p2p_addr(&addr) {
            return;
        }
        *self.p2p_peer.lock().unwrap_or_else(|e| e.into_inner()) = Some(addr);
    }

    #[cfg(test)]
    pub(super) fn set_test_p2p_peer(&self, addr: SocketAddr) {
        *self.p2p_peer.lock().unwrap_or_else(|e| e.into_inner()) = Some(addr);
    }

    pub fn set_p2p_side(&mut self, side: u8) {
        self.p2p_side = side;
    }

    /// Peer's P2P candidate list (from `extendData.p2p`), deduplicated, validated, and capped at 16.
    pub fn set_p2p_candidates(&self, addrs: Vec<SocketAddr>) {
        let mut filtered = Vec::with_capacity(addrs.len().min(MAX_P2P_CANDIDATES));
        for addr in addrs {
            if is_valid_p2p_addr(&addr) && !filtered.contains(&addr) {
                filtered.push(addr);
                if filtered.len() >= MAX_P2P_CANDIDATES {
                    break;
                }
            }
        }
        *self
            .p2p_candidates
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = filtered;
    }

    pub(super) fn is_authorized_p2p_source(&self, from: SocketAddr) -> bool {
        if self.p2p_peer() == Some(from) {
            return true;
        }
        self.p2p_candidates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&from)
    }

    pub(super) fn is_valid_p2p_packet(&self, pkt: &[u8], from: SocketAddr) -> bool {
        pkt.len() >= 10
            && pkt[0] == 0x7f
            && pkt[1] == 0x00
            && self.call_id != 0
            && pkt[3..7] == self.call_id.to_le_bytes()
            && pkt[2] == (self.p2p_side ^ 1)
            && self.is_authorized_p2p_source(from)
    }

    /// Send one P2P hello round to **unanswered** candidates.
    ///
    /// 15-byte packet layout:
    /// `7f 00 <side> <callId LE:4> 01 00 00 00 <round LE:2> 00 <index>`
    pub fn send_p2p_hello_round(&self) -> io::Result<()> {
        let round = self.p2p_round.fetch_add(1, Ordering::Relaxed) as u16;
        let mut targets = self
            .p2p_candidates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(peer) = self.p2p_peer()
            && !targets.contains(&peer)
        {
            targets.insert(0, peer);
        }
        let confirmed = self
            .p2p_confirmed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for (i, addr) in targets.iter().enumerate() {
            if confirmed.contains(addr) {
                continue;
            }
            let mut pkt = vec![0x7f, 0x00, self.p2p_side];
            pkt.extend_from_slice(&self.call_id.to_le_bytes());
            pkt.extend_from_slice(&[0x01, 0x00, 0x00, 0x00]);
            pkt.extend_from_slice(&round.to_le_bytes());
            pkt.push(0x00);
            pkt.push((i.min(0xff)) as u8);
            let _ = self.sock.send_to(&pkt, addr);
        }
        Ok(())
    }

    /// Whether any P2P addresses remain unanswered (to decide if further hellos are needed).
    pub fn p2p_pending(&self) -> bool {
        let mut targets = self
            .p2p_candidates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(peer) = self.p2p_peer()
            && !targets.contains(&peer)
        {
            targets.insert(0, peer);
        }
        let confirmed = self.p2p_confirmed.lock().unwrap_or_else(|e| e.into_inner());
        targets.iter().any(|a| !confirmed.contains(a))
    }

    /// Announce "starting audio media" (type `0x05`, send 3 copies before the first P2P audio packet).
    pub fn announce_p2p_media(&self) -> io::Result<()> {
        if self.p2p_side != 0 {
            return Ok(());
        }
        let Some(peer) = self.p2p_peer() else {
            return Ok(());
        };
        let mut pkt = vec![0x7f, 0x00, self.p2p_side];
        pkt.extend_from_slice(&self.call_id.to_le_bytes());
        pkt.extend_from_slice(&[0x05, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00]);
        for _ in 0..3 {
            let _ = self.sock.send_to(&pkt, peer);
        }
        Ok(())
    }

    /// P2P RTT Ping (type `0x04`, `pkt[9] = 1`) — sent every ~100 ms to the peer.
    pub fn send_p2p_keepalive(&self, ms: u16) -> io::Result<()> {
        let Some(peer) = self.p2p_peer() else {
            return Ok(());
        };
        let s = ms.to_string();
        let mut pkt = vec![0x7f, 0x00, self.p2p_side];
        pkt.extend_from_slice(&self.call_id.to_le_bytes());
        pkt.extend_from_slice(&[0x04, 0x00, 0x01]);
        pkt.extend_from_slice(&ms.to_le_bytes());
        pkt.extend_from_slice(&[0x00, 0x00]);
        pkt.extend_from_slice(&(s.len() as u32).to_le_bytes());
        pkt.extend_from_slice(s.as_bytes());
        pkt.resize(32, 0);
        self.sock.send_to(&pkt, peer)?;
        Ok(())
    }

    /// Peer's P2P address (learned from `7f 00 ...` packets).
    pub fn p2p_peer(&self) -> Option<SocketAddr> {
        *self.p2p_peer.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Returns `true` when the P2P path is bidirectional and received a packet within the last 2.5s
    /// (or in pure-P2P mode `stream_id == [0,0,0,0]`).
    pub fn has_active_p2p(&self) -> bool {
        if self.p2p_peer().is_none() {
            return false;
        }
        if self.stream_id == Some([0, 0, 0, 0]) {
            return true;
        }
        if !self.p2p_bidirectional.load(Ordering::Relaxed) {
            return false;
        }
        self.last_p2p_rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some_and(|t| t.elapsed() < Duration::from_millis(2500))
    }

    /// Address announcement packet (type `0x02` hello reply, `0x03` confirmation).
    fn send_p2p_report(&self, to: SocketAddr, kind: u8, seen: SocketAddr, index: u8) {
        let s = format!("{}|{}", seen.ip(), seen.port());
        let mut pkt = vec![0x7f, 0x00, self.p2p_side];
        pkt.extend_from_slice(&self.call_id.to_le_bytes());
        pkt.extend_from_slice(&[kind, 0, 0, 0, 0, 0, 0, index]);
        pkt.extend_from_slice(&(s.len() as u32).to_le_bytes());
        pkt.extend_from_slice(s.as_bytes());
        if index == 0xff {
            pkt.push(0xff);
        }
        let _ = self.sock.send_to(&pkt, to);
    }

    /// Reply to a P2P control packet (`7f 00 <dir> <callId> <kind> ...`).
    pub(super) fn handle_p2p_control(&self, pkt: &[u8], from: SocketAddr) {
        if !self.is_valid_p2p_packet(pkt, from) {
            return;
        }
        *self.p2p_peer.lock().unwrap_or_else(|e| e.into_inner()) = Some(from);
        let n = self.p2p_dbg.fetch_add(1, Ordering::Relaxed);
        if n < 20 {
            dbg(&format!(
                "P2P {from} type=0x{:02x} len={}",
                pkt[7],
                pkt.len()
            ));
        }
        match pkt[7] {
            0x01 if pkt.len() >= 15 => {
                let idx = pkt[14];
                self.send_p2p_report(from, 0x02, from, idx);
            }
            0x02 if pkt.len() >= 19 => {
                let s = format!("{}|{}", from.ip(), from.port());
                let mut ans = Vec::with_capacity(19 + s.len());
                ans.extend_from_slice(&[0x7f, 0x00, self.p2p_side]);
                ans.extend_from_slice(&self.call_id.to_le_bytes());
                ans.extend_from_slice(&[0x03, 0x00]);
                ans.extend_from_slice(&pkt[9..15]);
                ans.extend_from_slice(&(s.len() as u32).to_le_bytes());
                ans.extend_from_slice(s.as_bytes());
                let _ = self.sock.send_to(&ans, from);
            }
            0x04 if pkt[9] == 0x01 => {
                let mut pong = pkt.to_vec();
                pong[2] = self.p2p_side;
                pong[9] = 0x02;
                let _ = self.sock.send_to(&pong, from);
            }
            0x07 => self.on_audio_rtcp(&pkt[crate::voip::zrtc::P2P_HEADER..]),
            0x09 => self.on_video_rtcp(&pkt[crate::voip::zrtc::P2P_HEADER..]),
            _ => {}
        }
    }

    /// Query STUN to discover this socket's public IP:port (for P2P candidate type 1).
    pub fn public_endpoint(&self) -> io::Result<SocketAddr> {
        let servers: Vec<SocketAddr> = ("stun.l.google.com", 19302u16)
            .to_socket_addrs()
            .map(|it| it.filter(|s| s.is_ipv4()).collect())
            .unwrap_or_default();
        if servers.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "stun resolve"));
        }
        let txid: [u8; 12] = rand::random();
        let mut req = vec![0x00, 0x01, 0x00, 0x00, 0x21, 0x12, 0xA4, 0x42];
        req.extend_from_slice(&txid);
        self.sock
            .set_read_timeout(Some(Duration::from_millis(1200)))?;
        let mut buf = [0u8; 1024];
        let restore = || {
            let _ = self.sock.set_read_timeout(Some(Duration::from_millis(200)));
        };
        for srv in servers {
            let _ = self.sock.send_to(&req, srv);
            let deadline = Instant::now() + Duration::from_millis(1200);
            while Instant::now() < deadline {
                match self.sock.recv_from(&mut buf) {
                    Ok((n, _))
                        if n >= 20
                            && buf[0] == 0x01
                            && buf[1] == 0x01
                            && buf[4..8] == [0x21, 0x12, 0xA4, 0x42]
                            && buf[8..20] == txid =>
                    {
                        let len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
                        let end = (20 + len).min(n);
                        let mut pos = 20;
                        while pos + 4 <= end {
                            let at = u16::from_be_bytes([buf[pos], buf[pos + 1]]);
                            let al = u16::from_be_bytes([buf[pos + 2], buf[pos + 3]]) as usize;
                            if pos + 4 + al > n {
                                break;
                            }
                            let val = &buf[pos + 4..pos + 4 + al];
                            if (at == 0x0020 || at == 0x0001) && al >= 8 && val[1] == 0x01 {
                                let xor = at == 0x0020;
                                let port = u16::from_be_bytes([val[2], val[3]])
                                    ^ if xor { 0x2112 } else { 0 };
                                let c = [0x21u8, 0x12, 0xA4, 0x42];
                                let ip = Ipv4Addr::new(
                                    val[4] ^ if xor { c[0] } else { 0 },
                                    val[5] ^ if xor { c[1] } else { 0 },
                                    val[6] ^ if xor { c[2] } else { 0 },
                                    val[7] ^ if xor { c[3] } else { 0 },
                                );
                                restore();
                                return Ok(SocketAddr::new(IpAddr::V4(ip), port));
                            }
                            pos += 4 + ((al + 3) & !3);
                        }
                    }
                    Ok(_) => continue,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.kind() == io::ErrorKind::TimedOut =>
                    {
                        break;
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::ConnectionRefused
                                | io::ErrorKind::ConnectionReset
                                | io::ErrorKind::NetworkUnreachable
                                | io::ErrorKind::HostUnreachable
                        ) =>
                    {
                        continue;
                    }
                    Err(e) => {
                        restore();
                        return Err(e);
                    }
                }
            }
        }
        restore();
        Err(io::Error::new(io::ErrorKind::TimedOut, "stun timeout"))
    }
}
