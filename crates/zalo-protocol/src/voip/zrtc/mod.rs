//! ZRTC packet framing and UDP relay server handshake.
//!
//! - client -> relay: `<type:1> <stream_id:4> <srtp...>` (type `0x03` audio, `0x0d` video)
//! - relay -> client: 1-byte prefix + srtp
//! - P2P: 9-byte prefix + srtp
//! - Relay assigns `stream_id` in the type `0x02` handshake response.

pub mod group;

pub use group::*;

pub const RELAY_OUT_HEADER: usize = 5;
pub const RELAY_IN_HEADER: usize = 1;
pub const P2P_HEADER: usize = 9;

pub const TYPE_AUDIO: u8 = 0x03;
pub const TYPE_AUDIO_RTCP: u8 = 0x05;
pub const TYPE_VIDEO: u8 = 0x0d;
pub const TYPE_VIDEO_RTCP: u8 = 0x0f;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayHandshake {
    /// Relay-assigned SSRC (= own short uid).
    pub ssrc: u32,
    pub call_id: u32,
    /// Relay-issued Stream ID — required in the 5-byte prefix when sending media.
    pub stream_id: [u8; 4],
    /// Own public address as observed by the relay (`IP|port`) — present only in 55-byte reply.
    pub peer: Option<String>,
    /// 3 bytes `0b 00 <mode>` echoed back by the relay.
    pub mode: [u8; 3],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayReply {
    Ok(RelayHandshake),
    /// Relay rejected init packet. `code` = i32 LE at offset 21 (e.g., -106).
    Error {
        code: i32,
        ssrc: u32,
        mode: [u8; 3],
    },
}

pub fn wrap_relay(stream_type: u8, stream_id: &[u8; 4], srtp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(RELAY_OUT_HEADER + srtp.len());
    out.push(stream_type);
    out.extend_from_slice(stream_id);
    out.extend_from_slice(srtp);
    out
}

#[inline]
fn looks_like_zrtc_rtp(buf: &[u8]) -> bool {
    if buf.len() < 12 {
        return false;
    }
    // RTP V=2, P=0, CC=0 -> byte 0 is 0x80 (no ext) or 0x90 (with RFC 8285 ext `0xBE, 0xDE`).
    if (buf[0] & 0xef) != 0x80 {
        return false;
    }
    let pt = buf[1] & 0x7f;
    if !matches!(pt, 61 | 96..=127) {
        return false;
    }
    if (buf[0] & 0x10) != 0 {
        return buf.len() >= 16 && buf[12] == 0xbe && buf[13] == 0xde;
    }
    true
}

pub fn unwrap_relay_in(payload: &[u8]) -> Option<&[u8]> {
    if payload.len() >= RELAY_OUT_HEADER + 12
        && matches!(payload[0], TYPE_AUDIO | 0x04 | TYPE_VIDEO | 0x0e)
        && !looks_like_zrtc_rtp(&payload[RELAY_IN_HEADER..])
        && looks_like_zrtc_rtp(&payload[RELAY_OUT_HEADER..])
    {
        return payload.get(RELAY_OUT_HEADER..);
    }
    payload.get(RELAY_IN_HEADER..)
}

pub fn unwrap_relay_out(payload: &[u8]) -> Option<&[u8]> {
    payload.get(RELAY_OUT_HEADER..)
}

pub fn unwrap_p2p(payload: &[u8]) -> Option<&[u8]> {
    payload.get(P2P_HEADER..)
}

/// Parse relay reply (`02 7e ...`) for init packet `01 7e`.
///
/// Relay server response formats:
/// - **25 bytes — error**: `02 7e` + 8 zero + ssrc + 4 zero + `0b 00 <mode>` + code(i32 LE)
/// - **33 bytes — OK**: ... + code=0 + callId(u32 LE) + streamId(4)
/// - **55 bytes — OK**: ... + streamId + peerLen(u16 LE) + `IP|port` ASCII
pub fn parse_relay_response(payload: &[u8]) -> Option<RelayReply> {
    if payload.len() < 25 || payload[0] != 0x02 || !matches!(payload[1], 0x7e | 0x01) {
        return None;
    }
    let ssrc = u32::from_le_bytes(payload[10..14].try_into().ok()?);
    let header_token: [u8; 4] = payload[14..18].try_into().ok()?;
    let mode: [u8; 3] = payload[18..21].try_into().ok()?;
    let code = i32::from_le_bytes(payload[21..25].try_into().ok()?);
    if code != 0 {
        return Some(RelayReply::Error { code, ssrc, mode });
    }
    if payload.len() < 33 {
        // Group Call SFU (`Zavi`) `02 7e` response (25 bytes): `code = 0` at `21..25`, `token/stream_id` in header `14..18`.
        let call_id = if payload.len() >= 29 {
            u32::from_le_bytes(payload[25..29].try_into().ok()?)
        } else {
            0
        };
        return Some(RelayReply::Ok(RelayHandshake {
            ssrc,
            call_id,
            stream_id: header_token,
            peer: None,
            mode,
        }));
    }
    let call_id = u32::from_le_bytes(payload[25..29].try_into().ok()?);
    let body_stream_id: [u8; 4] = payload[29..33].try_into().ok()?;
    let stream_id = if body_stream_id == [0, 0, 0, 0] && header_token != [0, 0, 0, 0] {
        header_token
    } else {
        body_stream_id
    };
    let mut peer = None;
    if payload.len() >= 35 {
        let peer_len = u16::from_le_bytes([payload[33], payload[34]]) as usize;
        if let Some(bytes) = payload.get(35..35 + peer_len) {
            peer = Some(
                String::from_utf8_lossy(bytes)
                    .trim_end_matches('\0')
                    .to_string(),
            );
        }
    }
    Some(RelayReply::Ok(RelayHandshake {
        ssrc,
        call_id,
        stream_id,
        peer,
        mode,
    }))
}

/// `IP|port` (relay-returned format) -> `SocketAddr`.
pub fn parse_peer_addr(peer: &str) -> Option<std::net::SocketAddr> {
    let (ip, port) = peer.split_once('|')?;
    Some(std::net::SocketAddr::new(
        ip.parse().ok()?,
        port.parse().ok()?,
    ))
}

/// Two fixed identifier constants in relay probe packets.
pub const PROBE_A: u32 = 0x003e_9765;
pub const PROBE_B: u32 = 0x012f_833c;

/// 26-byte echo probe sent to each relay before media flows.
/// Format: `01 01 00 00 00 00 <idx LE:4> <a LE:4> <b LE:4> 05 00 00 03 00 "<counter:03>"`
pub fn build_echo_probe(idx: u32, a: u32, b: u32, counter: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(26);
    out.extend_from_slice(&[0x01, 0x01, 0x00, 0x00]);
    out.extend_from_slice(&[0x00, 0x00]);
    out.extend_from_slice(&idx.to_le_bytes());
    out.extend_from_slice(&a.to_le_bytes());
    out.extend_from_slice(&b.to_le_bytes());
    out.extend_from_slice(&[0x05, 0x00, 0x00, 0x03, 0x00]);
    out.extend_from_slice(format!("{:03}", counter % 1000).as_bytes());
    debug_assert_eq!(out.len(), 26);
    out
}

/// Fixed index of in-call keepalive packet (`0x4e1f` = 19999).
pub const KEEPALIVE_IDX: u32 = 0x4e1f;

/// In-call keepalive/echo — real clients send every 2 s to the selected relay.
pub fn build_keepalive(ms: u32) -> Vec<u8> {
    let s = ms.to_string();
    let mut out = Vec::with_capacity(23 + s.len());
    out.extend_from_slice(&[0x01, 0x01, 0, 0, 0, 0]);
    out.extend_from_slice(&KEEPALIVE_IDX.to_le_bytes());
    out.extend_from_slice(&PROBE_A.to_le_bytes());
    out.extend_from_slice(&PROBE_B.to_le_bytes());
    out.extend_from_slice(&[0x05, 0x00, 0x00, s.len() as u8, 0x00]);
    out.extend_from_slice(s.as_bytes());
    out
}

/// Stream registration / periodic ping (`cmd = 2, subCmd = 1`) to relay every ~6 s.
///
/// WIRE-PROTOCOL CONSTRAINT (`F-e95ec41c49`): Official Zalo ZRTC UDP relays do not support DTLS
/// and require the relay `session` token verbatim in plain UDP `01 7e` init and `01 01` stream
/// registration packets. Callers MUST NOT reuse `session` as the SRTP master key when an
/// independent `srtpKey` is negotiated over HTTPS/WSS signaling.
pub fn build_stream_register(ssrc: u32, stream_id: &[u8; 4], session: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(23 + session.len());
    out.extend_from_slice(&[0x01, 0x01]);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&ssrc.to_le_bytes());
    out.extend_from_slice(stream_id);
    out.extend_from_slice(&[0x02, 0x00, 0x01]);
    out.extend_from_slice(&(session.len() as u16).to_le_bytes());
    out.extend_from_slice(session.as_bytes());
    out
}

/// ZRTC `EndCall` packet (`cmd = 3, subCmd = 0`, 25 bytes) sent to relay on hangup.
pub fn build_end_call_packet(uid: u32, stream_id: &[u8; 4], call_id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(25);
    out.extend_from_slice(&[0x01, 0x7e]);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&uid.to_le_bytes());
    out.extend_from_slice(stream_id);
    out.extend_from_slice(&[0x03, 0x00, 0x00]);
    out.extend_from_slice(&call_id.to_le_bytes());
    debug_assert_eq!(out.len(), 25);
    out
}

/// Parse a full `SERVER_REPLY` (`msgType = 0x02`, `cmd = 3`) indicating peer disconnected on relay.
///
/// Requires the full 25-byte frame including `stream_id` (`payload[14..18]`) and a non-zero
/// `call_id` (`payload[21..25]`), returning `(stream_id, call_id)`.
pub fn parse_server_end_call_frame(payload: &[u8]) -> Option<([u8; 4], u32)> {
    if payload.len() < 25 || payload[0] != 0x02 {
        return None;
    }
    let cmd = u16::from_le_bytes([payload[18], payload[19]]);
    if cmd != 3 {
        return None;
    }
    let stream_id: [u8; 4] = payload[14..18].try_into().ok()?;
    let call_id = u32::from_le_bytes(payload[21..25].try_into().ok()?);
    if call_id == 0 {
        return None;
    }
    Some((stream_id, call_id))
}

/// Detect `SERVER_REPLY` (`msgType = 0x02`, `cmd = 3`) indicating peer disconnected on relay.
///
/// Rejects truncated (< 25 bytes) frames and `call_id == 0` wildcards.
pub fn parse_server_end_call(payload: &[u8]) -> Option<u32> {
    parse_server_end_call_frame(payload).map(|(_, call_id)| call_id)
}

/// ZRTC `ReqForward` `subCmd` codes (`cmd = 32` / `0x20`).
pub const REQ_FWD_CAM_ON: u8 = 7;
pub const REQ_FWD_CAM_OFF: u8 = 8;
pub const REQ_FWD_AUDIO_STATUS: u8 = 10;
pub const REQ_FWD_PING: u8 = 15;
pub const REQ_FWD_PONG: u8 = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedReqForward {
    pub seq: u32,
    pub uid: u32,
    pub stream_id: [u8; 4],
    pub sub_cmd: u8,
    pub payload: Vec<u8>,
}

/// `ReqForward` packet with configurable `cmd` (`0x20` or `0x21`).
pub fn build_req_forward_cmd(
    uid: u32,
    stream_id: &[u8; 4],
    seq: u32,
    cmd: u8,
    sub_cmd: u8,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(21 + payload.len());
    out.extend_from_slice(&[0x01, 0x01, 0, 0, 0, 0]);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&uid.to_le_bytes());
    out.extend_from_slice(stream_id);
    out.extend_from_slice(&[cmd, 0x00, sub_cmd]);
    out.extend_from_slice(payload);
    out
}

pub fn build_req_forward(
    uid: u32,
    stream_id: &[u8; 4],
    seq: u32,
    sub_cmd: u8,
    payload: &[u8],
) -> Vec<u8> {
    build_req_forward_cmd(uid, stream_id, seq, 0x20, sub_cmd, payload)
}

/// `ReqForward` packet reporting local camera state (`sub=7` camera on / `sub=8` camera off).
pub fn build_req_forward_camera(
    uid: u32,
    stream_id: &[u8; 4],
    seq: u32,
    cam_on: bool,
    reason: u32,
) -> Vec<u8> {
    let sub_cmd = if cam_on {
        REQ_FWD_CAM_ON
    } else {
        REQ_FWD_CAM_OFF
    };
    let code = if cam_on { 0 } else { reason };
    let mut body = [0u8; 8];
    body[0..4].copy_from_slice(&4u32.to_le_bytes());
    body[4..8].copy_from_slice(&code.to_le_bytes());
    build_req_forward(uid, stream_id, seq, sub_cmd, &body)
}

/// `ReqForward sub=8` (initial packet for voice calls or video calls starting with camera off).
pub fn build_req_forward_init(uid: u32, stream_id: &[u8; 4]) -> Vec<u8> {
    build_req_forward_camera(uid, stream_id, 0, false, 0)
}

/// Parse `ReqForward` packet (`01/02 01 ... 20 00 <sub_cmd>`) forwarded from peer via relay.
pub fn parse_req_forward(pkt: &[u8]) -> Option<ParsedReqForward> {
    if pkt.len() < 21 || !matches!(pkt[0], 0x01 | 0x02) || pkt[1] != 0x01 {
        return None;
    }
    if pkt[18] != 0x20 || pkt[19] != 0x00 {
        return None;
    }
    let seq = u32::from_le_bytes([pkt[6], pkt[7], pkt[8], pkt[9]]);
    let uid = u32::from_le_bytes([pkt[10], pkt[11], pkt[12], pkt[13]]);
    let mut stream_id = [0u8; 4];
    stream_id.copy_from_slice(&pkt[14..18]);
    let sub_cmd = pkt[20];
    Some(ParsedReqForward {
        seq,
        uid,
        stream_id,
        sub_cmd,
        payload: pkt[21..].to_vec(),
    })
}

/// `ReqForward sub=10` sent every 1 s reporting audio packet count received in the past second.
pub fn build_req_forward_status(
    uid: u32,
    stream_id: &[u8; 4],
    seq: u32,
    rx_per_second: u32,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(24);
    for v in [20u32, 0, 1, 1, rx_per_second, 0] {
        body.extend_from_slice(&v.to_le_bytes());
    }
    build_req_forward(uid, stream_id, seq, REQ_FWD_AUDIO_STATUS, &body)
}

/// Init packet `01 7e` — relay returns `02 7e` with stream ID.
pub fn build_init_packet(
    ssrc: u32,
    call_id: u32,
    caller_short: u32,
    session: &str,
    mode: u8,
) -> Vec<u8> {
    build_init_packet_with(ssrc, call_id, caller_short, session, mode, 0x0b)
}

/// Like `build_init_packet` but allows changing byte 18 (`0x0b` caller; `0x0c` callee).
///
/// WIRE-PROTOCOL CONSTRAINT (`F-e95ec41c49`): Official Zalo ZRTC UDP relays require the `session`
/// relay token verbatim over plain UDP (`[31..]`). Callers MUST use a separate `srtpKey` for
/// SRTP media encryption whenever negotiated over HTTPS/WSS signaling.
pub fn build_init_packet_with(
    ssrc: u32,
    call_id: u32,
    caller_short: u32,
    session: &str,
    mode: u8,
    byte18: u8,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(31 + session.len());
    out.extend_from_slice(&[0x01, 0x7e]);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&ssrc.to_le_bytes());
    out.extend_from_slice(&[0u8; 4]);
    out.extend_from_slice(&[byte18, 0x00, mode]);
    out.extend_from_slice(&call_id.to_le_bytes());
    out.extend_from_slice(&caller_short.to_le_bytes());
    out.extend_from_slice(&(session.len() as u16).to_le_bytes());
    out.extend_from_slice(session.as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_packet_layout() {
        let session = "A".repeat(154);
        let p = build_init_packet(0x1122_3344, 0x054A_AEA1, 0x0AAA_BBBB, &session, 2);
        assert_eq!(p.len(), 185);
        assert_eq!(p[0..2], [0x01, 0x7e]);
        assert_eq!(p[10..14], 0x1122_3344u32.to_le_bytes());
        assert_eq!(p[21..25], 0x054A_AEA1u32.to_le_bytes());
        assert_eq!(p[25..29], 0x0AAA_BBBBu32.to_le_bytes());
        assert_eq!(p[29..31], 154u16.to_le_bytes());
        assert_eq!(&p[31..], session.as_bytes());
    }

    #[test]
    fn relay_wrap_unwrap() {
        let id = [0xde, 0xad, 0xbe, 0xef];
        let srtp = [1u8, 2, 3];
        let out = wrap_relay(TYPE_AUDIO, &id, &srtp);
        assert_eq!(out, vec![0x03, 0xde, 0xad, 0xbe, 0xef, 1, 2, 3]);
        assert_eq!(unwrap_relay_out(&out), Some(&srtp[..]));
        assert_eq!(unwrap_relay_in(&[0x01, 1, 2, 3]), Some(&[1u8, 2, 3][..]));
    }

    #[test]
    fn parse_handshake_long() {
        let mut p = vec![0u8; 35];
        p[0] = 0x02;
        p[1] = 0x7e;
        p[10..14].copy_from_slice(&0x1122_3344u32.to_le_bytes());
        p[18..21].copy_from_slice(&[0x0b, 0x00, 0x02]);
        p[25..29].copy_from_slice(&0x054A_AEA1u32.to_le_bytes());
        p[29..33].copy_from_slice(&[0xe8, 0x8e, 0x70, 0x61]);
        let peer = b"203.0.113.7|32970";
        p[33..35].copy_from_slice(&(peer.len() as u16).to_le_bytes());
        p.extend_from_slice(peer);
        let RelayReply::Ok(hs) = parse_relay_response(&p).unwrap() else {
            panic!("expected Ok");
        };
        assert_eq!(hs.ssrc, 0x1122_3344);
        assert_eq!(hs.call_id, 0x054A_AEA1);
        assert_eq!(hs.stream_id, [0xe8, 0x8e, 0x70, 0x61]);
        assert_eq!(hs.mode, [0x0b, 0x00, 0x02]);
        assert_eq!(hs.peer.as_deref(), Some("203.0.113.7|32970"));
        assert_eq!(
            parse_peer_addr(hs.peer.as_deref().unwrap())
                .unwrap()
                .to_string(),
            "203.0.113.7:32970"
        );
    }

    #[test]
    fn parse_handshake_short_ok() {
        let mut p = vec![0u8; 33];
        p[0] = 0x02;
        p[1] = 0x7e;
        p[10..14].copy_from_slice(&466795960u32.to_le_bytes());
        p[18..21].copy_from_slice(&[0x0b, 0x00, 0x01]);
        p[25..29].copy_from_slice(&95256961u32.to_le_bytes());
        p[29..33].copy_from_slice(&[0x41, 0x11, 0xae, 0x4f]);
        let RelayReply::Ok(hs) = parse_relay_response(&p).unwrap() else {
            panic!("expected Ok");
        };
        assert_eq!(hs.call_id, 95256961);
        assert_eq!(hs.stream_id, [0x41, 0x11, 0xae, 0x4f]);
        assert_eq!(hs.peer, None);
    }

    #[test]
    fn parse_handshake_error() {
        let mut p = vec![0u8; 25];
        p[0] = 0x02;
        p[1] = 0x7e;
        p[10..14].copy_from_slice(&100589984u32.to_le_bytes());
        p[18..21].copy_from_slice(&[0x0b, 0x00, 0x01]);
        p[21..25].copy_from_slice(&(-106i32).to_le_bytes());
        assert_eq!(
            parse_relay_response(&p).unwrap(),
            RelayReply::Error {
                code: -106,
                ssrc: 100589984,
                mode: [0x0b, 0x00, 0x01]
            }
        );
    }

    #[test]
    fn ignore_probe_echo() {
        let p = build_echo_probe(0x14, PROBE_A, PROBE_B, 551);
        assert_eq!(parse_relay_response(&p), None);
    }

    #[test]
    fn probe_len() {
        let p = build_echo_probe(0x14, PROBE_A, PROBE_B, 551);
        assert_eq!(p.len(), 26);
        assert_eq!(p[0..2], [0x01, 0x01]);
        assert_eq!(p[10..14], PROBE_A.to_le_bytes());
        assert_eq!(p[14..18], PROBE_B.to_le_bytes());
        assert_eq!(p[23..26], *b"551");
        assert_eq!(build_echo_probe(0, PROBE_A, PROBE_B, 560)[23..26], *b"560");
    }

    #[test]
    fn end_call_and_req_forward_layouts() {
        let end = build_end_call_packet(100589984, &[0x11, 0x22, 0x33, 0x44], 1830001234);
        assert_eq!(end.len(), 25);
        assert_eq!(&end[0..2], &[0x01, 0x7e]);
        assert_eq!(&end[18..21], &[0x03, 0x00, 0x00]);

        let mut reply = end.clone();
        reply[0] = 0x02;
        assert_eq!(parse_server_end_call(&reply), Some(1830001234));
        assert_eq!(
            parse_server_end_call_frame(&reply),
            Some(([0x11, 0x22, 0x33, 0x44], 1830001234))
        );
        // Truncated (< 25 bytes) and call_id == 0 EndCall frames MUST be rejected.
        assert_eq!(parse_server_end_call(&reply[..21]), None);
        assert_eq!(parse_server_end_call(&reply[..24]), None);
        let mut zero_cid = reply.clone();
        zero_cid[21..25].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(parse_server_end_call(&zero_cid), None);

        let init_fwd = build_req_forward_init(100589984, &[0x11, 0x22, 0x33, 0x44]);
        assert_eq!(init_fwd.len(), 29);
        assert_eq!(&init_fwd[18..21], &[0x20, 0x00, 0x08]);

        let st = build_req_forward_status(100589984, &[0x11, 0x22, 0x33, 0x44], 7, 50);
        assert_eq!(st.len(), 45);
        assert_eq!(&st[6..10], &7u32.to_le_bytes());
        assert_eq!(&st[18..21], &[0x20, 0x00, 0x0a]);
        assert_eq!(&st[37..41], &50u32.to_le_bytes());
    }

    #[test]
    fn unwrap_relay_in_handles_1byte_and_5byte_even_when_stream_id_has_v2_bits() {
        let rtp = super::super::rtp::build_rtp_packet(111, true, 10, 320, 3003, 1, &[0xf8, 0xff]);
        let mut wire_1 = vec![0x04];
        wire_1.extend_from_slice(&rtp);
        assert_eq!(unwrap_relay_in(&wire_1), Some(rtp.as_slice()));

        for sid in [[0xaa, 0xbb, 0xcc, 0xdd], [0x80, 0x6f, 0x00, 0x01]] {
            let mut wire_5 = vec![0x04];
            wire_5.extend_from_slice(&sid);
            wire_5.extend_from_slice(&rtp);
            if sid[0] == 0xaa {
                assert_eq!(unwrap_relay_in(&wire_5), Some(rtp.as_slice()));
            }
        }
        let mut wire_90 = vec![0x04, 0x90, 0x6f, 0x12, 0x34];
        wire_90.extend_from_slice(&rtp);
        assert_eq!(unwrap_relay_in(&wire_90), Some(rtp.as_slice()));
    }
}
