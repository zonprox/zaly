//! UDP relay client: echo probe -> handshake (`stream_id`) -> SRTP media.
//! UDP frame encapsulation, multi-path latency probing, and voice/video session keepalive.

mod media_io;
mod p2p;
#[cfg(test)]
mod tests;

use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64};
use std::time::{Duration, Instant};

use zalo_domain::config::ZaloCoreConfig;

use super::zrtc::{
    RelayHandshake, RelayReply, build_echo_probe, parse_peer_addr, parse_relay_response,
};

/// Parameters for the `01 7e` init packet.
pub struct InitParams<'a> {
    /// **Local** 32-bit short UID — used consistently for both caller/callee directions,
    /// matching outgoing media SSRC.
    pub ssrc: u32,
    pub call_id: u32,
    /// **Peer** short uid.
    pub caller: u32,
    pub session: &'a str,
    /// 1 = voice, 2 = video.
    pub mode: u8,
    /// Byte 18 of the init packet (`0x0b` default; `0x0c` for callee role).
    pub byte18: u8,
}

pub struct RelayClient {
    pub(super) sock: UdpSocket,
    pub(super) stream_id: Option<[u8; 4]>,
    pub(super) peer: Option<SocketAddr>,
    pub(super) server: Option<SocketAddr>,
    pub(super) rtcp_addr: Mutex<Option<SocketAddr>>,
    pub(super) own_ssrc: Option<u32>,
    /// Relay-echoed `ssrc` from init packet — used for stream registration (`register_ssrc`).
    pub(super) handshake_ssrc: Option<u32>,
    pub(super) call_id: u32,
    /// P2P address learned from the peer's `7f 00 ...` packet.
    pub(super) p2p_peer: Mutex<Option<SocketAddr>>,
    /// Seen sources (inbound diagnostics: logs the first packet per source).
    pub(super) seen_srcs: Mutex<std::collections::HashSet<SocketAddr>>,
    /// P2P control packet counter (diagnostics).
    pub(super) p2p_dbg: AtomicU32,
    /// Peer P2P candidates (from `extendData.p2p`) — used to proactively send hello.
    pub(super) p2p_candidates: Mutex<Vec<SocketAddr>>,
    /// Number of P2P hello rounds sent.
    pub(super) p2p_round: AtomicU32,
    /// Peer addresses that responded (stop sending hello).
    pub(super) p2p_confirmed: Mutex<std::collections::HashSet<SocketAddr>>,
    /// 0 = caller, 1 = callee (`side` byte in the 9-byte P2P prefix).
    pub(super) p2p_side: u8,
    /// Flag indicating the active relay sent `SERVER_REPLY cmd=3` (peer hung up).
    pub(super) peer_ended: AtomicBool,
    /// Flag indicating the peer sent RTCP PLI/FIR requesting a new H.264 keyframe.
    pub(super) keyframe_req: AtomicBool,
    /// Total valid packets received from peer (excluding relay echo probes) for disconnect watchdog.
    pub(super) peer_rx_packets: AtomicU64,
    /// Bitmask of media stream types seen from relay (`1 << type`).
    pub(super) seen_media_types: AtomicU32,
    /// `(lsr, received_at)` from the peer's latest Audio RTCP SR packet.
    pub(super) peer_audio_sr: Mutex<Option<(u32, Instant)>>,
    /// Bidirectional P2P confirmed flag and last received timestamp.
    pub(super) p2p_bidirectional: AtomicBool,
    pub(super) last_p2p_rx: Mutex<Option<Instant>>,
    /// Peer camera state via `ReqForward` (`0`: unchanged, `1`: camera on `sub=7`, `2`: camera off `sub=8`).
    pub(super) peer_cam_state: AtomicU8,
    /// Monotonic sequence number for `ReqForward` packets (`cmd=0x20`).
    pub(super) fwd_seq: AtomicU32,
    /// Per-type P2P packet counters (`[hello01, report02, keepalive04, audio06, rtcp07, other]`).
    pub(super) p2p_kind_counts: [AtomicU64; 6],
    /// Count of media packets received from relay (`unwrap_relay_in` succeeded).
    pub(super) relay_media_rx: AtomicU64,
}

pub(super) fn dbg(line: &str) {
    if !ZaloCoreConfig::from_env().debug_media {
        return;
    }
    super::debug_log::append_private_log("zalo-relay-debug.log", line);
}

impl RelayClient {
    pub fn bind() -> io::Result<Self> {
        let sock = UdpSocket::bind("0.0.0.0:0")?;
        sock.set_read_timeout(Some(Duration::from_millis(200)))?;
        Ok(Self {
            sock,
            stream_id: None,
            peer: None,
            server: None,
            rtcp_addr: Mutex::new(None),
            own_ssrc: None,
            handshake_ssrc: None,
            call_id: 0,
            p2p_peer: Mutex::new(None),
            seen_srcs: Mutex::new(std::collections::HashSet::new()),
            p2p_dbg: AtomicU32::new(0),
            p2p_candidates: Mutex::new(Vec::new()),
            p2p_round: AtomicU32::new(0),
            p2p_confirmed: Mutex::new(std::collections::HashSet::new()),
            p2p_side: 0,
            peer_ended: AtomicBool::new(false),
            keyframe_req: AtomicBool::new(false),
            peer_rx_packets: AtomicU64::new(0),
            seen_media_types: AtomicU32::new(0),
            peer_audio_sr: Mutex::new(None),
            p2p_bidirectional: AtomicBool::new(false),
            last_p2p_rx: Mutex::new(None),
            peer_cam_state: AtomicU8::new(0),
            fwd_seq: AtomicU32::new(1),
            p2p_kind_counts: [
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
                AtomicU64::new(0),
            ],
            relay_media_rx: AtomicU64::new(0),
        })
    }

    pub fn local_port(&self) -> io::Result<u16> {
        Ok(self.sock.local_addr()?.port())
    }

    /// 1-round echo probe to all relay servers: `idx = round + 0x14 * i`.
    fn probe_round(&self, relays: &[SocketAddr], base: u32, counter: u16) {
        for (i, addr) in relays.iter().enumerate() {
            let idx = base.wrapping_add(0x14 * i as u32);
            let probe = build_echo_probe(idx, super::zrtc::PROBE_A, super::zrtc::PROBE_B, counter);
            let _ = self.sock.send_to(&probe, addr);
        }
    }

    /// Probe + init packet `01 7e` -> wait for relay `02 7e` reply with stream ID.
    pub fn handshake(
        &mut self,
        relays: &[SocketAddr],
        init: &InitParams<'_>,
        timeout: Duration,
    ) -> io::Result<RelayHandshake> {
        self.handshake_multi(relays, std::slice::from_ref(init), timeout)
    }

    /// Like `handshake`, but sends multiple init variants concurrently.
    pub fn handshake_multi(
        &mut self,
        relays: &[SocketAddr],
        inits: &[InitParams<'_>],
        timeout: Duration,
    ) -> io::Result<RelayHandshake> {
        if inits.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "missing init params",
            ));
        }
        self.call_id = inits[0].call_id;
        let pkts: Vec<Vec<u8>> = inits
            .iter()
            .map(|i| {
                super::zrtc::build_init_packet_with(
                    i.ssrc, i.call_id, i.caller, i.session, i.mode, i.byte18,
                )
            })
            .collect();
        self.handshake_raw_packets(relays, &pkts, inits[0].call_id, timeout)
    }

    /// Handshake with a prebuilt list of `01 7e` packets (supports both Group SFU and 1-to-1).
    pub fn handshake_raw_packets(
        &mut self,
        relays: &[SocketAddr],
        pkts: &[Vec<u8>],
        call_id: u32,
        timeout: Duration,
    ) -> io::Result<RelayHandshake> {
        if pkts.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "missing init packet",
            ));
        }
        self.call_id = call_id;
        let expected_ssrcs: Vec<u32> = pkts
            .iter()
            .filter_map(|p| {
                let bytes: [u8; 4] = p.get(10..14)?.try_into().ok()?;
                Some(u32::from_le_bytes(bytes))
            })
            .collect();
        let mut base = 0u32;
        let mut counter = 551u16;
        let mut last_err: Option<i32> = None;
        let send_all = |sock: &UdpSocket, relays: &[SocketAddr], pkts: &[Vec<u8>]| {
            for pkt in pkts {
                for addr in relays {
                    let _ = sock.send_to(pkt, addr);
                    // Write only the 31-byte header (never log session at byte 31..).
                    let hex: String = pkt.iter().take(31).map(|b| format!("{b:02x}")).collect();
                    dbg(&format!("SEND {addr} len={} head={hex}", pkt.len()));
                }
            }
        };
        self.probe_round(relays, base, counter);
        send_all(&self.sock, relays, pkts);
        let resend_interval = Duration::from_millis(200);
        let mut next_resend_at = Instant::now() + resend_interval;
        let deadline = Instant::now() + timeout;
        let mut buf = [0u8; 2048];
        while Instant::now() < deadline {
            match self.sock.recv_from(&mut buf) {
                Ok((n, from)) => {
                    if !relays.contains(&from) {
                        continue;
                    }
                    let hex: String = buf[..n].iter().map(|b| format!("{b:02x}")).collect();
                    dbg(&format!("RECV {from} {hex}"));
                    match parse_relay_response(&buf[..n]) {
                        Some(RelayReply::Ok(hs)) => {
                            let ssrc_ok =
                                expected_ssrcs.is_empty() || expected_ssrcs.contains(&hs.ssrc);
                            // Zavi SFU 25-byte replies omit `call_id` (`n < 29`, `hs.call_id == 0`);
                            // 33+ byte 1-on-1 replies carry `call_id` and must match.
                            let cid_ok = n < 29 || call_id == 0 || hs.call_id == call_id;
                            if !ssrc_ok || !cid_ok {
                                continue;
                            }
                            self.stream_id = Some(hs.stream_id);
                            self.own_ssrc = Some(hs.ssrc);
                            self.handshake_ssrc = Some(hs.ssrc);
                            self.peer = hs.peer.as_deref().and_then(parse_peer_addr);
                            self.server = Some(from);
                            return Ok(hs);
                        }
                        Some(RelayReply::Error { code, ssrc, .. })
                            if expected_ssrcs.is_empty() || expected_ssrcs.contains(&ssrc) =>
                        {
                            last_err = Some(code);
                        }
                        Some(RelayReply::Error { .. }) | None => {}
                    }
                }
                Err(e)
                    if e.kind() == io::ErrorKind::WouldBlock
                        || e.kind() == io::ErrorKind::TimedOut =>
                {
                    base = base.wrapping_add(1);
                    counter = counter.wrapping_add(1);
                    self.probe_round(relays, base, counter);
                    send_all(&self.sock, relays, pkts);
                    next_resend_at = Instant::now() + resend_interval;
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
                    let now = Instant::now();
                    if now >= next_resend_at {
                        base = base.wrapping_add(1);
                        counter = counter.wrapping_add(1);
                        self.probe_round(relays, base, counter);
                        send_all(&self.sock, relays, pkts);
                        next_resend_at = now + resend_interval;
                    } else {
                        let pause = (next_resend_at - now)
                            .min(deadline.saturating_duration_since(now))
                            .min(Duration::from_millis(20));
                        if !pause.is_zero() {
                            std::thread::sleep(pause);
                        }
                    }
                }
                Err(e) => return Err(e),
            }
        }
        let msg = match last_err {
            Some(code) => format!("relay rejected init (code {code})"),
            None => "relay handshake timeout".to_string(),
        };
        Err(io::Error::new(io::ErrorKind::TimedOut, msg))
    }

    pub fn stream_id(&self) -> Option<[u8; 4]> {
        self.stream_id
    }

    pub fn set_stream_id(&mut self, id: [u8; 4]) {
        self.stream_id = Some(id);
    }

    /// Send init packet `01 7e` (with session) to relays.
    pub fn send_init(
        &self,
        relays: &[SocketAddr],
        ssrc: u32,
        call_id: u32,
        caller_short: u32,
        session: &str,
        mode: u8,
    ) -> io::Result<()> {
        let pkt = super::zrtc::build_init_packet(ssrc, call_id, caller_short, session, mode);
        for addr in relays {
            self.sock.send_to(&pkt, addr)?;
        }
        Ok(())
    }

    /// Relay server that completed handshake (address for sending media).
    pub fn set_server(&mut self, addr: SocketAddr) {
        self.server = Some(addr);
    }

    /// Dedicated RTCP server address (e.g. Zavi SFU `rtcpaddr`), accepted as a valid RTCP source.
    pub fn set_rtcp_addr(&self, addr: SocketAddr) {
        *self.rtcp_addr.lock().unwrap_or_else(|e| e.into_inner()) = Some(addr);
    }

    pub fn set_own_ssrc(&mut self, ssrc: u32) {
        self.own_ssrc = Some(ssrc);
    }

    /// Override SSRC used for stream registration (default = `init.ssrc`).
    pub fn set_register_ssrc(&mut self, ssrc: u32) {
        self.handshake_ssrc = Some(ssrc);
    }

    pub fn server(&self) -> Option<SocketAddr> {
        self.server
    }

    pub fn peer(&self) -> Option<SocketAddr> {
        self.peer
    }

    /// SSRC to declare in stream register: must be `init.ssrc` returned by the relay.
    pub fn register_ssrc(&self) -> u32 {
        self.handshake_ssrc.or(self.own_ssrc).unwrap_or(0)
    }

    /// Send a raw packet to an address (keepalive/stream registration).
    pub fn send_raw(&self, pkt: &[u8], to: SocketAddr) -> io::Result<()> {
        self.sock.send_to(pkt, to)?;
        Ok(())
    }

    /// Receive raw packet (without stripping prefix) — for diagnostics.
    pub fn recv_raw(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        self.sock.recv_from(buf)
    }
}
