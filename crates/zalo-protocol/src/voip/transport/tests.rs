use super::*;
use crate::voip::rtp::{
    PT_H264, PT_H264_PARAM, PT_OPUS, PT_VIDEO_STATS, build_rtp_packet, parse_rtp,
};
use crate::voip::zrtc::{
    RELAY_OUT_HEADER, TYPE_AUDIO, TYPE_AUDIO_RTCP, TYPE_VIDEO, TYPE_VIDEO_RTCP,
};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::time::Duration;

const TEST_KEY: &str = "0123456789abcdefghijklmnopqrst";

#[test]
fn send_audio_over_udp_without_duplicate() {
    let recv = UdpSocket::bind("127.0.0.1:0").unwrap();
    recv.set_read_timeout(Some(Duration::from_millis(80)))
        .unwrap();
    let addr = recv.local_addr().unwrap();

    let mut relay = RelayClient::bind().unwrap();
    relay.set_stream_id([1, 2, 3, 4]);
    let transport =
        MediaTransport::new(Arc::new(relay), addr, TEST_KEY, 0x1122_3344, 0x5566_7788).unwrap();
    transport.send_audio(&[9, 8, 7, 6]).unwrap();

    let mut buf = [0u8; 2048];
    let (n, _) = recv.recv_from(&mut buf).unwrap();
    assert_eq!(buf[0], TYPE_AUDIO);
    assert_eq!(&buf[1..5], &[1, 2, 3, 4]);
    let key = SrtpKey::from_session_blob(TEST_KEY).unwrap();
    let rtp = key.unprotect(&buf[RELAY_OUT_HEADER..n], 0).unwrap();
    assert_eq!(parse_rtp(&rtp).unwrap().payload, vec![9, 8, 7, 6]);
    assert!(recv.recv_from(&mut buf).is_err());
}

#[test]
fn audio_and_video_same_ssrc_same_seq_not_dropped_and_rtcp_sent() {
    let relay_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    relay_sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let relay_addr = relay_sock.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.set_stream_id([0xaa, 0xbb, 0xcc, 0xdd]);
    client.set_server(relay_addr);
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    let transport =
        MediaTransport::new(Arc::new(client), relay_addr, TEST_KEY, 1001, 1001).unwrap();
    transport.set_remote(TEST_KEY, 2002).unwrap();

    let key = SrtpKey::from_session_blob(TEST_KEY).unwrap();
    let a_rtp = build_rtp_packet(PT_OPUS, false, 42, 320, 2002, 10, &[1, 2, 3]);
    let v_rtp = build_rtp_packet(
        PT_H264_PARAM,
        true,
        42,
        9000,
        2002,
        11,
        &[0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1f],
    );
    let mut a_wire = vec![0x04];
    a_wire.extend_from_slice(&key.protect(&a_rtp, 0).unwrap());
    let mut v_wire = vec![0x0e];
    v_wire.extend_from_slice(&key.protect(&v_rtp, 0).unwrap());

    relay_sock.send_to(&a_wire, client_addr).unwrap();
    relay_sock.send_to(&v_wire, client_addr).unwrap();

    let p1 = transport.try_recv_packet().unwrap().unwrap();
    let p2 = transport.try_recv_packet().unwrap().unwrap();
    assert_eq!(p1.payload_type, PT_OPUS);
    assert_eq!(p2.payload_type, PT_H264_PARAM);
    assert_eq!(transport.take_rx_audio_second(), 1);
    assert_eq!(transport.stats(), (2, 0));

    transport.send_twcc();
    let mut buf = [0u8; 512];
    let (_n, _) = relay_sock.recv_from(&mut buf).unwrap();
    assert_eq!(buf[0], TYPE_AUDIO_RTCP);
    assert_eq!(&buf[5..7], &[0x8f, 205]);

    transport.send_pli();
    let (n2, _) = relay_sock.recv_from(&mut buf).unwrap();
    assert_eq!(n2, 5 + 12);
    assert_eq!(buf[0], TYPE_VIDEO_RTCP);
    assert_eq!(&buf[5..7], &[0x81, 206]);
}

#[test]
fn one_to_one_video_uses_standard_srtp_and_group_uses_noseq() {
    let relay_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    relay_sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let relay_addr = relay_sock.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.set_stream_id([0x11, 0x22, 0x33, 0x44]);
    client.set_server(relay_addr);
    let transport =
        MediaTransport::new(Arc::new(client), relay_addr, TEST_KEY, 1001, 1001).unwrap();
    let key = SrtpKey::from_session_blob(TEST_KEY).unwrap();
    let sample_au = [
        0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1f, 0, 0, 0, 1, 0x65, 0x88, 0x84,
    ];

    transport
        .send_video_annexb_at_us(&sample_au, true, Some(1000))
        .unwrap();
    let mut buf = [0u8; 2048];
    let (n, _) = relay_sock.recv_from(&mut buf).unwrap();
    assert_eq!(buf[0], TYPE_VIDEO);
    let rtp = key
        .unprotect(&buf[5..n], 0)
        .expect("1:1 video must use standard SRTP");
    assert_eq!(rtp[1] & 0x7f, PT_H264_PARAM);

    transport.enable_video_noseq();
    transport.enable_group_stream_types();
    transport
        .send_video_annexb_at_us(&sample_au, true, Some(40_000))
        .unwrap();
    let (n2, _) = relay_sock.recv_from(&mut buf).unwrap();
    assert_eq!(buf[0], 0x0e);
    let rtp2 = key
        .unprotect_noseq(&buf[5..n2], 0)
        .expect("group video must use srtpNoSeq");
    assert_eq!(rtp2[1] & 0x7f, PT_H264_PARAM);
}

#[test]
fn multi_ssrc_concurrent_speakers_decrypt_without_roc_collision() {
    let relay_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    relay_sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let relay_addr = relay_sock.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.set_stream_id([0x10, 0x20, 0x30, 0x40]);
    client.set_server(relay_addr);
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    const ALT_KEY: &str = "abcdefghijklmnopqrst0123456789";
    let transport =
        MediaTransport::new(Arc::new(client), relay_addr, TEST_KEY, 2002, 2002).unwrap();
    transport
        .enable_multi_ssrc_remote(TEST_KEY, Some(ALT_KEY))
        .unwrap();

    let k1 = SrtpKey::from_session_blob(TEST_KEY).unwrap();
    let k2 = SrtpKey::from_session_blob(ALT_KEY).unwrap();

    let echo_rtp = build_rtp_packet(PT_OPUS, false, 10, 320, 2002, 1, &[9, 9]);
    let mut echo_wire = vec![0x04];
    echo_wire.extend_from_slice(&k1.protect(&echo_rtp, 0).unwrap());
    relay_sock.send_to(&echo_wire, client_addr).unwrap();
    assert!(transport.try_recv_packet().unwrap().is_none());

    let send_opus =
        |ssrc: u32, seq: u16, roc: u32, payload: &[u8], key: &SrtpKey, five_byte: bool| {
            let rtp = build_rtp_packet(PT_OPUS, false, seq, (seq as u32) * 320, ssrc, seq, payload);
            let srtp = key.protect(&rtp, roc).unwrap();
            let mut wire = if five_byte {
                vec![0x04, 0x10, 0x20, 0x30, 0x40]
            } else {
                vec![0x04]
            };
            wire.extend_from_slice(&srtp);
            relay_sock.send_to(&wire, client_addr).unwrap();
        };

    send_opus(1001, 52_000, 0, &[0xaa, 1], &k1, false);
    send_opus(3003, 500, 0, &[0xbb, 2], &k2, false);
    send_opus(4004, 65_535, 0, &[0xcc, 3], &k1, false);
    send_opus(4004, 0, 1, &[0xcc, 4], &k1, true);
    send_opus(1001, 52_001, 0, &[0xaa, 5], &k1, false);

    let r1 = transport.try_recv_packet().unwrap().unwrap();
    let r2 = transport.try_recv_packet().unwrap().unwrap();
    let r3 = transport.try_recv_packet().unwrap().unwrap();
    let (r4, roc4) = transport.try_recv_packet_with_roc().unwrap().unwrap();
    let r5 = transport.try_recv_packet().unwrap().unwrap();

    assert_eq!((r1.ssrc, r1.payload.as_slice()), (1001, &[0xaa, 1][..]));
    assert_eq!((r2.ssrc, r2.payload.as_slice()), (3003, &[0xbb, 2][..]));
    assert_eq!((r3.ssrc, r3.payload.as_slice()), (4004, &[0xcc, 3][..]));
    assert_eq!(
        (r4.ssrc, roc4, r4.payload.as_slice()),
        (4004, 1, &[0xcc, 4][..])
    );
    assert_eq!((r5.ssrc, r5.payload.as_slice()), (1001, &[0xaa, 5][..]));
    assert_eq!(transport.take_rx_audio_second(), 5);
}

#[test]
fn accepts_authenticated_audio_with_dynamic_peer_ssrc_and_alt_key() {
    let relay_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    relay_sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let relay_addr = relay_sock.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.set_stream_id([0x11, 0x22, 0x33, 0x44]);
    client.set_server(relay_addr);
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    const ALT_KEY: &str = "zyxwvutsrqponmlkjihgfedcba9876";
    let transport =
        MediaTransport::new(Arc::new(client), relay_addr, TEST_KEY, 1001, 1001).unwrap();
    transport.set_remote(TEST_KEY, 2002).unwrap();
    transport.set_remote_alt(ALT_KEY);

    let k_alt = SrtpKey::from_session_blob(ALT_KEY).unwrap();
    let rtp = build_rtp_packet(PT_OPUS, false, 7, 320, 9009, 1, &[0x48, 0x12, 0x34]);
    let mut wire = vec![0x04];
    wire.extend_from_slice(&k_alt.protect(&rtp, 0).unwrap());
    relay_sock.send_to(&wire, client_addr).unwrap();

    let got = transport.try_recv_packet().unwrap().unwrap();
    assert_eq!(got.ssrc, 9009);
    assert_eq!(got.payload, vec![0x48, 0x12, 0x34]);
    assert!(transport.rx_diag_summary().contains("learned_ssrc=9009"));

    transport.send_audio(&[0xbe, 0xef]).unwrap();
    let mut buf = [0u8; 2048];
    let (n, _) = relay_sock.recv_from(&mut buf).unwrap();
    let dec = k_alt
        .unprotect(&buf[RELAY_OUT_HEADER..n], 0)
        .expect("peer must decrypt TX with promoted ALT_KEY");
    assert_eq!(parse_rtp(&dec).unwrap().payload, vec![0xbe, 0xef]);
}

#[test]
fn pt100_probe_records_twcc_and_video_skipped_seq_without_false_loss() {
    let relay_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    relay_sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let relay_addr = relay_sock.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.set_stream_id([0xaa, 0xbb, 0xcc, 0xdd]);
    client.set_server(relay_addr);
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    let transport =
        MediaTransport::new(Arc::new(client), relay_addr, TEST_KEY, 1001, 1001).unwrap();
    transport.set_remote(TEST_KEY, 2002).unwrap();
    let k = SrtpKey::from_session_blob(TEST_KEY).unwrap();

    let v1 = build_rtp_packet(PT_H264, false, 10, 90_000, 2002, 500, &[0x1c, 0x80, 1, 2]);
    let mut w1 = vec![0x0e];
    w1.extend_from_slice(&k.protect(&v1, 0).unwrap());
    relay_sock.send_to(&w1, client_addr).unwrap();
    assert!(transport.try_recv_packet().unwrap().is_some());
    assert!(transport.rx_video_idle_for().is_some());

    let p100 = build_rtp_packet(PT_VIDEO_STATS, false, 11, 90_000, 2002, 501, &[0xde, 0xad]);
    let mut w2 = vec![0x0e];
    w2.extend_from_slice(&k.protect(&p100, 0).unwrap());
    relay_sock.send_to(&w2, client_addr).unwrap();
    assert!(transport.try_recv_packet().unwrap().is_none());
    assert!(transport.rx_diag_summary().contains("drop_pt=100(twcc)"));
    assert_eq!(transport.take_video_skipped_seqs(), vec![11]);

    let v2 = build_rtp_packet(PT_H264, true, 12, 90_000, 2002, 502, &[0x1c, 0x40, 3, 4]);
    let mut w3 = vec![0x0e];
    w3.extend_from_slice(&k.protect(&v2, 0).unwrap());
    relay_sock.send_to(&w3, client_addr).unwrap();
    let got = transport.try_recv_packet().unwrap().unwrap();
    assert_eq!(got.seq, 12);

    transport.send_twcc();
    let mut buf = [0u8; 2048];
    let (n, _) = relay_sock.recv_from(&mut buf).unwrap();
    assert_eq!(buf[0], TYPE_AUDIO_RTCP);
    let rtcp = &buf[RELAY_OUT_HEADER..n];
    assert_eq!(rtcp[0], 0x8f);
    assert_eq!(rtcp[1], 205);
    let base_seq = u16::from_be_bytes([rtcp[12], rtcp[13]]);
    let pkt_count = u16::from_be_bytes([rtcp[14], rtcp[15]]);
    assert_eq!((base_seq, pkt_count), (500, 3));
}

#[test]
fn srtp_fallback_locks_after_first_authenticated_packet_and_blocks_tag4_downgrade() {
    let relay_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    relay_sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let relay_addr = relay_sock.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.set_stream_id([0x11, 0x22, 0x33, 0x44]);
    client.set_server(relay_addr);
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    const ALT_KEY: &str = "zyxwvutsrqponmlkjihgfedcba9876";
    let transport =
        MediaTransport::new(Arc::new(client), relay_addr, TEST_KEY, 1001, 1001).unwrap();
    transport.set_remote(TEST_KEY, 2002).unwrap();
    transport.set_remote_alt(ALT_KEY);
    transport.register_session_candidates(TEST_KEY, Some(ALT_KEY));

    let k_primary = SrtpKey::from_session_blob(TEST_KEY).unwrap();
    let k_alt = SrtpKey::from_session_blob(ALT_KEY).unwrap();

    // Packet 1 authenticates with full 80-bit tag -> locks SRTP session.
    let rtp1 = build_rtp_packet(PT_OPUS, false, 1, 320, 2002, 1, &[1, 2, 3]);
    let srtp1 = k_primary.protect(&rtp1, 0).unwrap();
    let mut wire1 = vec![0x04];
    wire1.extend_from_slice(&srtp1);
    relay_sock.send_to(&wire1, client_addr).unwrap();
    assert!(transport.try_recv_packet().unwrap().is_some());

    // Packet 2 truncates the 10-byte HMAC tag down to 4 bytes (downgrade attempt) -> MUST drop.
    let rtp2 = build_rtp_packet(PT_OPUS, false, 2, 640, 2002, 2, &[4, 5, 6]);
    let srtp2 = k_primary.protect(&rtp2, 0).unwrap();
    let mut wire2_tag4 = vec![0x04];
    wire2_tag4.extend_from_slice(&srtp2[..srtp2.len() - 6]);
    relay_sock.send_to(&wire2_tag4, client_addr).unwrap();
    assert!(
        transport.try_recv_packet().unwrap().is_none(),
        "mid-call 32-bit MAC downgrade must be rejected"
    );

    // Packet 3 forged with ALT_KEY after lock -> MUST drop and MUST NOT mutate TX key.
    let rtp3 = build_rtp_packet(PT_OPUS, false, 3, 960, 2002, 3, &[7, 8, 9]);
    let mut wire3_alt = vec![0x04];
    wire3_alt.extend_from_slice(&k_alt.protect(&rtp3, 0).unwrap());
    relay_sock.send_to(&wire3_alt, client_addr).unwrap();
    assert!(
        transport.try_recv_packet().unwrap().is_none(),
        "mid-call key switch must be rejected"
    );

    // Outbound TX must still use TEST_KEY with full 80-bit HMAC-SHA1.
    transport.send_audio(&[0xaa, 0xbb]).unwrap();
    let mut buf = [0u8; 2048];
    let (n, _) = relay_sock.recv_from(&mut buf).unwrap();
    let dec = k_primary
        .unprotect(&buf[RELAY_OUT_HEADER..n], 0)
        .expect("TX must remain encrypted with primary 80-bit key");
    assert_eq!(parse_rtp(&dec).unwrap().payload, vec![0xaa, 0xbb]);
}

#[test]
fn unauthenticated_pt100_and_twcc_do_not_poison_transport_state() {
    let relay_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    relay_sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let relay_addr = relay_sock.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.set_stream_id([0x11, 0x22, 0x33, 0x44]);
    client.set_server(relay_addr);
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    let transport =
        MediaTransport::new(Arc::new(client), relay_addr, TEST_KEY, 1001, 1001).unwrap();
    transport.set_remote(TEST_KEY, 0).unwrap();

    // Send unauthenticated PT_VIDEO_STATS with TWCC ext from an attacker (invalid tag / no SRTP).
    let forged = build_rtp_packet(PT_VIDEO_STATS, false, 10, 90_000, 0xdead_beef, 999, &[1, 2]);
    let mut wire = vec![0x0e];
    wire.extend_from_slice(&forged);
    relay_sock.send_to(&wire, client_addr).unwrap();
    assert!(transport.try_recv_packet().unwrap().is_none());

    assert_eq!(transport.peer_ssrc.load(Ordering::Relaxed), 0);
    assert!(transport.take_video_skipped_seqs().is_empty());
    assert!(transport.twcc.lock().unwrap().arrivals_is_empty_for_test());
}

#[test]
fn replay_window_permanently_rejects_old_packets_past_128_and_forged_jumps() {
    let relay_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    relay_sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let relay_addr = relay_sock.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.set_stream_id([0x11, 0x22, 0x33, 0x44]);
    client.set_server(relay_addr);
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    let transport =
        MediaTransport::new(Arc::new(client), relay_addr, TEST_KEY, 1001, 1001).unwrap();
    transport.set_remote(TEST_KEY, 2002).unwrap();
    let k = SrtpKey::from_session_blob(TEST_KEY).unwrap();

    let send_audio = |seq: u16| {
        let rtp = build_rtp_packet(PT_OPUS, false, seq, (seq as u32) * 320, 2002, seq, &[1, 2]);
        let mut wire = vec![0x04];
        wire.extend_from_slice(&k.protect(&rtp, 0).unwrap());
        relay_sock.send_to(&wire, client_addr).unwrap();
    };

    send_audio(1);
    assert!(transport.try_recv_packet().unwrap().is_some());

    // Forged packet with huge seq must NOT shift replay window.
    let forged = build_rtp_packet(PT_OPUS, false, 50_000, 0, 2002, 50_000, &[0; 16]);
    let mut forged_wire = vec![0x04];
    forged_wire.extend_from_slice(&forged);
    relay_sock.send_to(&forged_wire, client_addr).unwrap();
    assert!(transport.try_recv_packet().unwrap().is_none());

    // Advance legitimately past 128-packet window (seq = 2..=300).
    for seq in 2..=300u16 {
        send_audio(seq);
        assert!(transport.try_recv_packet().unwrap().is_some());
    }

    // Replaying seq=1 (beyond 128-packet floor) MUST be permanently rejected.
    send_audio(1);
    assert!(
        transport.try_recv_packet().unwrap().is_none(),
        "replayed packet older than 128 window must be dropped"
    );
    // Replaying seq=250 (duplicate inside window) MUST also be rejected.
    send_audio(250);
    assert!(transport.try_recv_packet().unwrap().is_none());
}

#[test]
fn multi_ssrc_video_roc_is_isolated_per_ssrc_and_evicts_stalest_peer() {
    let relay_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    relay_sock
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let relay_addr = relay_sock.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.set_stream_id([0x10, 0x20, 0x30, 0x40]);
    client.set_server(relay_addr);
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    let transport =
        MediaTransport::new(Arc::new(client), relay_addr, TEST_KEY, 2002, 2002).unwrap();
    transport.enable_multi_ssrc_remote(TEST_KEY, None).unwrap();
    transport.enable_video_noseq();
    let k = SrtpKey::from_session_blob(TEST_KEY).unwrap();

    // Publisher A (ssrc 3003) wraps video seq from 0x1000 -> 0x5000 -> 0x9000 -> 0xd000 -> 0x0001 (roc=1).
    for &(seq, roc) in &[
        (0x1000u16, 0u32),
        (0x5000, 0),
        (0x9000, 0),
        (0xd000, 0),
        (0x0001, 1),
    ] {
        let rtp = build_rtp_packet(PT_H264, true, seq, 90_000, 3003, seq, &[0x65, 1, 2, 3]);
        let mut wire = vec![0x0e];
        wire.extend_from_slice(&k.protect_noseq(&rtp, roc).unwrap());
        relay_sock.send_to(&wire, client_addr).unwrap();
        let (pkt, got_roc) = transport.try_recv_packet_with_roc().unwrap().unwrap();
        assert_eq!(pkt.ssrc, 3003);
        assert_eq!(got_roc, roc);
    }

    // Publisher B (ssrc 4004) starts at seq=10, roc=0 — MUST NOT inherit publisher A's roc=1.
    let rtp_b = build_rtp_packet(PT_H264, true, 10, 90_000, 4004, 10, &[0x65, 9, 8, 7]);
    let mut wire_b = vec![0x0e];
    wire_b.extend_from_slice(&k.protect_noseq(&rtp_b, 0).unwrap());
    relay_sock.send_to(&wire_b, client_addr).unwrap();
    let (pkt_b, roc_b) = transport.try_recv_packet_with_roc().unwrap().unwrap();
    assert_eq!(pkt_b.ssrc, 4004);
    assert_eq!(roc_b, 0);
    assert_eq!(pkt_b.payload, vec![0x65, 9, 8, 7]);

    // Verify SSRC table eviction at 64 entries allows a 65th speaker to register.
    for i in 1..=65u32 {
        let ssrc = 10_000 + i;
        let rtp = build_rtp_packet(PT_OPUS, false, 1, 320, ssrc, 1, &[0xaa]);
        let mut wire = vec![0x04];
        wire.extend_from_slice(&k.protect(&rtp, 0).unwrap());
        relay_sock.send_to(&wire, client_addr).unwrap();
        assert!(transport.try_recv_packet().unwrap().is_some());
    }
    let map = transport.peer_audio_roc.lock().unwrap();
    assert_eq!(map.len(), MAX_MULTI_SSRC_PEERS);
    assert!(map.contains_key(&10_065));
}

#[test]
fn twcc_recorder_caps_arrivals_rejects_huge_jumps_and_bounds_build() {
    let mut twcc = TwccRecorder::default();
    twcc.add(10, 1.0);
    // Huge forward jump > 4096 must be ignored instead of creating a huge gap scan.
    twcc.add(10 + 20_000, 2.0);
    twcc.add(11, 3.0);
    let pkts = twcc.build(100, 200);
    assert_eq!(pkts.len(), 1);
    let count = u16::from_be_bytes([pkts[0][14], pkts[0][15]]);
    assert_eq!(count, 2);

    // Arrival map is bounded at 2048 entries and build() caps packets emitted per call.
    for i in 0..3000u16 {
        twcc.add(100 + i, i as f64);
    }
    let batch = twcc.build(100, 200);
    assert!(batch.len() <= 8);
}
