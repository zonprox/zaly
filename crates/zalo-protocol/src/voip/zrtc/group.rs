//! ZRTC group call (`Zavi` SFU) packet builders.

/// ZRTC init packet for **Group Call (`Zavi` SFU)**.
pub fn build_group_init_packet(
    uid: u32,
    call_id: u32,
    is_host: bool,
    session: &str,
    audio_on: bool,
    unmuted: bool,
) -> Vec<u8> {
    build_group_init_packet_with_ver(uid, call_id, is_host, session, audio_on, unmuted, 0xff)
}

/// Like `build_group_init_packet` with explicit `ver_byte` parameter.
pub fn build_group_init_packet_with_ver(
    uid: u32,
    _call_id: u32,
    _is_host: bool,
    session: &str,
    audio_on: bool,
    unmuted: bool,
    _ver_byte: u8,
) -> Vec<u8> {
    build_group_init_packet_magic(uid, _call_id, session, audio_on, unmuted, [0x01, 0x01])
}

/// Like `build_group_init_packet_with_ver`, selecting the 2-byte header magic (`01 01` or `01 7e`).
pub fn build_group_init_packet_magic(
    uid: u32,
    call_id: u32,
    session: &str,
    audio_on: bool,
    unmuted: bool,
    magic: [u8; 2],
) -> Vec<u8> {
    build_group_init_packet_magic_video(uid, call_id, session, audio_on, unmuted, magic, false)
}

/// Group call init packet with explicit `video` flag (`0x03` video, `0x02` audio).
///
/// WIRE-PROTOCOL CONSTRAINT (`F-e95ec41c49`): Official Zavi SFU relays require the `session`
/// token verbatim in plain UDP init packets; callers must use a separate `srtpKey` for SRTP
/// whenever negotiated over HTTPS/WSS signaling.
pub fn build_group_init_packet_magic_video(
    uid: u32,
    _call_id: u32,
    session: &str,
    audio_on: bool,
    unmuted: bool,
    magic: [u8; 2],
    video: bool,
) -> Vec<u8> {
    let _ = (audio_on, unmuted);
    let extra: [u8; 6] = [
        0x04,
        0x00,
        0x00,
        if video { 0x03 } else { 0x02 },
        0x01,
        0x01,
    ];
    let mut out = Vec::with_capacity(38 + session.len());
    out.extend_from_slice(&magic);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&uid.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0x0bu16.to_le_bytes());
    out.push(0x04);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(session.len() as u16).to_le_bytes());
    out.extend_from_slice(session.as_bytes());
    out.extend_from_slice(&extra);
    out
}

/// `ReqForward 0x0c` payload announcing the group publisher's video quality layers.
pub fn build_group_quality_payload(layers: &[(u8, u32, u16, u16)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + 1 + 9 * layers.len());
    out.extend_from_slice(&((1 + 9 * layers.len()) as u16).to_le_bytes());
    out.push(layers.len() as u8);
    for (id, br, w, h) in layers {
        out.push(*id);
        out.extend_from_slice(&br.to_le_bytes());
        out.extend_from_slice(&w.to_le_bytes());
        out.extend_from_slice(&h.to_le_bytes());
    }
    out
}

/// `ReqForward 0x0d` payload — media stream subscriber list (`u16 len LE` + `u8 count` + N×`[u32 uid LE, u8 mask]`).
pub fn build_group_subscribers_payload(
    self_uid: u32,
    others: &[u32],
    include_self: bool,
    peer_mask: u8,
) -> Vec<u8> {
    let mut list: Vec<(u32, u8)> = others
        .iter()
        .copied()
        .filter(|&u| u != 0 && u != self_uid)
        .map(|u| (u, peer_mask))
        .collect();
    if include_self && self_uid != 0 {
        list.push((self_uid, 0xff));
    }
    list.sort_unstable_by_key(|(u, _)| *u);
    list.dedup_by_key(|(u, _)| *u);
    let count = list.len().min(u8::MAX as usize);
    let mut out = Vec::with_capacity(2 + 1 + 5 * count);
    out.extend_from_slice(&((1 + 5 * count) as u16).to_le_bytes());
    out.push(count as u8);
    for (uid, mask) in list.into_iter().take(count) {
        out.extend_from_slice(&uid.to_le_bytes());
        out.push(mask);
    }
    out
}

/// Group `VideoControl` packet (`0x20/0x0a`).
pub fn build_group_video_control_payload(extra: &str) -> Vec<u8> {
    let b = extra.as_bytes();
    let mut out = Vec::with_capacity(2 + 4 + b.len());
    out.extend_from_slice(&(b.len() as u16).to_le_bytes());
    out.extend_from_slice(b);
    out
}

/// `GroupReferenceClockRequest` packet (`0x21/0x0f`, 21-byte header only).
pub fn build_group_reference_clock_payload(_a: u32, _b: u32, _c: u32) -> Vec<u8> {
    Vec::new()
}

/// `GroupMultiSyncRequest` packet (`0x21/0x0e`, 21-byte header only).
pub fn build_group_multi_sync_payload(a: u32, b: u32, c: u32) -> Vec<u8> {
    build_group_reference_clock_payload(a, b, c)
}

/// ZRTC keep-alive Ping packet for **Group Call (`Zavi` SFU)**.
pub fn build_group_ping_packet(
    uid: u32,
    stream_id: &[u8; 4],
    call_id: u32,
    is_host: bool,
    session: &str,
    audio_on: bool,
    unmuted: bool,
) -> Vec<u8> {
    build_group_ping_packet_video(
        uid, stream_id, call_id, is_host, session, audio_on, unmuted, false,
    )
}

/// Group ping packet with explicit `video` flag (`0x03` video, `0x02` audio).
///
/// WIRE-PROTOCOL CONSTRAINT (`F-e95ec41c49`): Official Zavi SFU relays require `session`
/// verbatim in periodic UDP keepalives.
pub fn build_group_ping_packet_video(
    uid: u32,
    stream_id: &[u8; 4],
    call_id: u32,
    is_host: bool,
    session: &str,
    _audio_on: bool,
    _unmuted: bool,
    video: bool,
) -> Vec<u8> {
    let _ = (call_id, _audio_on, _unmuted);
    let magic: [u8; 2] = if is_host { [0x01, 0x7e] } else { [0x01, 0x01] };
    let mut out = Vec::with_capacity(36 + session.len());
    out.extend_from_slice(&magic);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&uid.to_le_bytes());
    out.extend_from_slice(stream_id);
    out.extend_from_slice(&[0x33, 0x00, 0x01]);
    out.extend_from_slice(&[0u8; 8]);
    out.extend_from_slice(&(session.len() as u16).to_le_bytes());
    out.extend_from_slice(session.as_bytes());
    out.extend_from_slice(&[0x03, 0x00, 0x00, if video { 0x03 } else { 0x02 }, 0x01]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voip::zrtc::{RelayReply, parse_relay_response};

    #[test]
    fn group_init_and_zavi_ping_and_25byte_ok_response() {
        let session = "S".repeat(154);
        let init_callee = build_group_init_packet(2002, 777000111, false, &session, true, true);
        assert_eq!(init_callee.len(), 191);
        assert_eq!(&init_callee[0..2], &[0x01, 0x01]);
        assert_eq!(&init_callee[10..14], &2002u32.to_le_bytes());
        assert_eq!(&init_callee[14..18], &[0u8; 4]);
        assert_eq!(&init_callee[18..21], &[0x0b, 0x00, 0x04]);
        assert_eq!(&init_callee[21..29], &[0u8; 8]);
        assert_eq!(&init_callee[29..31], &154u16.to_le_bytes());
        assert_eq!(&init_callee[31..185], session.as_bytes());
        assert_eq!(
            &init_callee[185..191],
            &[0x04, 0x00, 0x00, 0x02, 0x01, 0x01]
        );

        let init_v5 =
            build_group_init_packet_with_ver(2002, 777000111, true, &session, true, false, 0x05);
        assert_eq!(&init_v5[18..21], &[0x0b, 0x00, 0x04]);
        assert_eq!(&init_v5[21..29], &[0u8; 8]);

        let ping = build_group_ping_packet(
            2002,
            &[0x11, 0x22, 0x33, 0x44],
            777000111,
            false,
            &session,
            true,
            true,
        );
        assert_eq!(ping.len(), 190);
        assert_eq!(&ping[0..2], &[0x01, 0x01]);
        assert_eq!(&ping[14..18], &[0x11, 0x22, 0x33, 0x44]);
        assert_eq!(&ping[18..21], &[0x33, 0x00, 0x01]);
        assert_eq!(&ping[21..29], &[0u8; 8]);
        assert_eq!(&ping[29..31], &154u16.to_le_bytes());
        assert_eq!(&ping[185..190], &[0x03, 0x00, 0x00, 0x02, 0x01]);

        let mut resp = vec![0u8; 25];
        resp[0] = 0x02;
        resp[1] = 0x7e;
        resp[10..14].copy_from_slice(&2002u32.to_le_bytes());
        resp[14..18].copy_from_slice(&[0xaa, 0xbb, 0xcc, 0xdd]);
        resp[18..21].copy_from_slice(&[0x0c, 0x00, 0x04]);
        resp[21..25].copy_from_slice(&0i32.to_le_bytes());
        let RelayReply::Ok(hs) = parse_relay_response(&resp).unwrap() else {
            panic!("expected 25-byte Zavi Ok response");
        };
        assert_eq!(hs.ssrc, 2002);
        assert_eq!(hs.stream_id, [0xaa, 0xbb, 0xcc, 0xdd]);
    }

    #[test]
    fn group_subscribers_match_real_iphone_capture() {
        let payload = build_group_subscribers_payload(
            100589984,
            &[466795960, 464511826, 100589984, 466795960],
            true,
            0xff,
        );
        assert_eq!(
            payload,
            vec![
                0x10, 0x00, 0x03, 0xa0, 0xe1, 0xfe, 0x05, 0xff, 0x52, 0xe3, 0xaf, 0x1b, 0xff, 0xb8,
                0xbd, 0xd2, 0x1b, 0xff
            ],
        );
        let callee = build_group_subscribers_payload(466795960, &[100589984], true, 0x03);
        assert_eq!(
            callee,
            vec![
                0x0b, 0x00, 0x02, 0xa0, 0xe1, 0xfe, 0x05, 0x03, 0xb8, 0xbd, 0xd2, 0x1b, 0xff
            ],
        );
        assert_eq!(
            build_group_subscribers_payload(0, &[], true, 0xff),
            vec![1, 0, 0]
        );
        assert_eq!(
            build_group_subscribers_payload(466795960, &[100589984, 466795960], false, 0x06),
            vec![0x06, 0x00, 0x01, 0xa0, 0xe1, 0xfe, 0x05, 0x06]
        );
    }
}
