use super::*;
use crate::voip::zrtc::{
    REQ_FWD_PING, REQ_FWD_PONG, build_end_call_packet, build_req_forward, build_req_forward_camera,
    parse_req_forward,
};
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::thread;

fn handshake_reply(ssrc: u32, call_id: u32, stream_id: [u8; 4], peer: &str) -> Vec<u8> {
    let mut p = vec![0u8; 35];
    p[0] = 0x02;
    p[1] = 0x7e;
    p[10..14].copy_from_slice(&ssrc.to_le_bytes());
    p[18..21].copy_from_slice(&[0x0b, 0x00, 0x01]);
    p[25..29].copy_from_slice(&call_id.to_le_bytes());
    p[29..33].copy_from_slice(&stream_id);
    p[33..35].copy_from_slice(&(peer.len() as u16).to_le_bytes());
    p.extend_from_slice(peer.as_bytes());
    p
}

#[test]
fn handshake_and_wrap() {
    let relay = UdpSocket::bind("127.0.0.1:0").unwrap();
    let relay_addr = relay.local_addr().unwrap();
    let id = [0xe8, 0x8e, 0x70, 0x61];
    let t = thread::spawn(move || {
        let mut buf = [0u8; 256];
        let (n, _from) = relay.recv_from(&mut buf).unwrap();
        assert_eq!(n, 26);
        let (n, from) = relay.recv_from(&mut buf).unwrap();
        assert_eq!(n, 185);
        assert_eq!(&buf[..2], &[0x01, 0x7e]);
        assert_eq!(buf[10..14], 0x1122_3344u32.to_le_bytes());
        relay
            .send_to(
                &handshake_reply(0x1122_3344, 0x054A_AEA1, id, "203.0.113.7|4200"),
                from,
            )
            .unwrap();
    });

    let mut client = RelayClient::bind().unwrap();
    let hs = client
        .handshake(
            &[relay_addr],
            &InitParams {
                ssrc: 0x1122_3344,
                call_id: 0x054A_AEA1,
                caller: 0x0AAA_BBBB,
                session: &"S".repeat(154),
                mode: 1,
                byte18: 0x0b,
            },
            Duration::from_millis(800),
        )
        .unwrap();
    assert_eq!(hs.stream_id, id);
    assert_eq!(hs.call_id, 0x054A_AEA1);
    assert_eq!(client.peer(), Some("203.0.113.7:4200".parse().unwrap()));
    t.join().unwrap();
}

#[test]
fn media_wrap() {
    let mut client = RelayClient::bind().unwrap();
    client.stream_id = Some([1, 2, 3, 4]);
    let relay = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = relay.local_addr().unwrap();
    client
        .send_media(super::super::zrtc::TYPE_AUDIO, &[9, 8, 7], addr)
        .unwrap();
    let mut buf = [0u8; 32];
    let (n, _) = relay.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..n], &[0x03, 1, 2, 3, 4, 9, 8, 7]);
}

#[test]
fn p2p_bind_peer_and_ping_pong_and_server_end_call() {
    let peer_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    peer_sock
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let peer_addr = peer_sock.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.call_id = 0x1234_5678;
    client.set_p2p_side(0);
    client.set_server(peer_addr);
    client.set_test_p2p_peer(peer_addr);
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    // 1. Phone sends P2P BIND_PEER (0x02) -> client replies BIND_ANSWER (0x03).
    let mut bind_peer = vec![0x7f, 0x00, 0x01];
    bind_peer.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    bind_peer.extend_from_slice(&[0x02, 0x00, 0x05, 0x00, 0x00, 0x00, 0x00, 0x02]);
    bind_peer.extend_from_slice(&9u32.to_le_bytes());
    bind_peer.extend_from_slice(b"127.0.0.1");
    peer_sock.send_to(&bind_peer, client_addr).unwrap();

    let mut buf = [0u8; 256];
    assert!(client.recv_media(&mut buf).unwrap().is_none());
    let (_n, _) = peer_sock.recv_from(&mut buf).unwrap();
    assert_eq!(buf[0], 0x7f);
    assert_eq!(buf[2], 0x00);
    assert_eq!(buf[7], 0x03);
    assert_eq!(&buf[9..15], &[0x05, 0x00, 0x00, 0x00, 0x00, 0x02]);

    // 2. Phone sends P2P KEEPALIVE Ping (0x04, byte 9 == 1) -> client replies Pong (byte 9 == 2).
    let mut ping = vec![0x7f, 0x00, 0x01];
    ping.extend_from_slice(&0x1234_5678u32.to_le_bytes());
    ping.extend_from_slice(&[0x04, 0x00, 0x01, 0x64, 0x00]);
    ping.resize(32, 0);
    peer_sock.send_to(&ping, client_addr).unwrap();
    assert!(client.recv_media(&mut buf).unwrap().is_none());
    let (n, _) = peer_sock.recv_from(&mut buf).unwrap();
    assert_eq!(n, 32);
    assert_eq!(buf[2], 0x00);
    assert_eq!(buf[7], 0x04);
    assert_eq!(buf[9], 0x02);

    // 3. Relay other than `self.server` sends SERVER_REPLY cmd=3 -> MUST be ignored.
    let stale_sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut stale_end = build_end_call_packet(100, &[1, 2, 3, 4], 0x1234_5678);
    stale_end[0] = 0x02;
    stale_sock.send_to(&stale_end, client_addr).unwrap();
    assert!(client.recv_media(&mut buf).unwrap().is_none());
    assert!(
        !client.take_peer_ended(),
        "must ignore EndCall from stale/unknown relay"
    );

    // 4. Active relay sends SERVER_REPLY cmd=3 -> client sets peer_ended flag.
    client.set_stream_id([1, 2, 3, 4]);
    let mut srv_end = build_end_call_packet(100, &[1, 2, 3, 4], 0x1234_5678);
    srv_end[0] = 0x02;
    peer_sock.send_to(&srv_end, client_addr).unwrap();
    assert!(client.recv_media(&mut buf).unwrap().is_none());
    assert!(client.take_peer_ended());
    assert!(!client.take_peer_ended());

    // 5. Peer sends ReqForward sub=7 / sub=8 and sub=15 (Forward Ping -> reply sub=16 Pong).
    let mut cam_on_pkt = build_req_forward_camera(200, &[1, 2, 3, 4], 7, true, 0);
    cam_on_pkt[0] = 0x02;
    peer_sock.send_to(&cam_on_pkt, client_addr).unwrap();
    assert!(client.recv_media(&mut buf).unwrap().is_none());
    assert_eq!(client.take_peer_camera_state(), Some(true));
    assert_eq!(client.take_peer_camera_state(), None);

    let cam_off_pkt = build_req_forward_camera(200, &[1, 2, 3, 4], 8, false, 9);
    peer_sock.send_to(&cam_off_pkt, client_addr).unwrap();
    assert!(client.recv_media(&mut buf).unwrap().is_none());
    assert_eq!(client.take_peer_camera_state(), Some(false));

    let fwd_ping = build_req_forward(200, &[1, 2, 3, 4], 42, REQ_FWD_PING, &[1, 2, 3, 4]);
    peer_sock.send_to(&fwd_ping, client_addr).unwrap();
    assert!(client.recv_media(&mut buf).unwrap().is_none());
    let (n, _) = peer_sock.recv_from(&mut buf).unwrap();
    let pong = parse_req_forward(&buf[..n]).expect("must reply ReqForward Pong");
    assert_eq!(pong.sub_cmd, REQ_FWD_PONG);
    assert_eq!(pong.seq, 42);
    assert_eq!(pong.payload, vec![1, 2, 3, 4]);
}

#[test]
fn empty_udp_packet_does_not_panic_and_returns_none() {
    let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
    let client = RelayClient::bind().unwrap();
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );
    sender.send_to(&[], client_addr).unwrap();
    let mut buf = [0u8; 64];
    assert!(client.recv_media(&mut buf).unwrap().is_none());
}

#[test]
fn p2p_candidates_filters_invalid_ips_dedups_and_caps_at_16() {
    let client = RelayClient::bind().unwrap();
    let mut cands: Vec<SocketAddr> = vec![
        "127.0.0.1:4000".parse().unwrap(),
        "169.254.169.254:4000".parse().unwrap(),
        "0.0.0.0:4000".parse().unwrap(),
        "224.0.0.1:4000".parse().unwrap(),
        "255.255.255.255:4000".parse().unwrap(),
        "203.0.113.1:0".parse().unwrap(),
        "[::1]:4000".parse().unwrap(),
        "[fe80::1]:4000".parse().unwrap(),
        "[::ffff:127.0.0.1]:4000".parse().unwrap(),
        "[::ffff:169.254.1.1]:4000".parse().unwrap(),
    ];
    // RFC1918 LAN candidate must still be permitted for local P2P hole-punching.
    let lan: SocketAddr = "192.168.1.42:5000".parse().unwrap();
    cands.push(lan);
    for i in 1..=20u8 {
        cands.push(format!("203.0.113.{i}:5000").parse().unwrap());
    }
    // Duplicate valid entry
    cands.push("203.0.113.1:5000".parse().unwrap());
    client.set_p2p_candidates(cands);

    let stored = client.p2p_candidates.lock().unwrap();
    assert_eq!(stored.len(), 16);
    assert!(
        stored
            .iter()
            .all(|a| super::p2p::is_valid_p2p_addr(a) && a.port() != 0)
    );
    assert_eq!(stored[0], lan);
    assert_eq!(stored[1], "203.0.113.1:5000".parse::<SocketAddr>().unwrap());
    assert!(!stored.contains(&"169.254.169.254:4000".parse().unwrap()));
    assert!(!stored.contains(&"[fe80::1]:4000".parse().unwrap()));

    // set_p2p_peer must likewise drop link-local addresses while accepting valid LAN peers.
    client.set_p2p_peer("169.254.169.254:4000".parse().unwrap());
    assert!(client.p2p_peer().is_none());
    client.set_p2p_peer("[fe80::1]:4000".parse().unwrap());
    assert!(client.p2p_peer().is_none());
    client.set_p2p_peer(lan);
    assert_eq!(client.p2p_peer(), Some(lan));
}

#[test]
fn unauthenticated_p2p_and_non_server_relay_packets_are_rejected() {
    let attacker = UdpSocket::bind("127.0.0.1:0").unwrap();
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let server_addr = server.local_addr().unwrap();

    let mut client = RelayClient::bind().unwrap();
    client.call_id = 0xAABB_CCDD;
    client.set_p2p_side(0);
    client.set_server(server_addr);
    client.set_stream_id([1, 2, 3, 4]);
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    // 1. P2P disabled (no candidates, no p2p_peer) -> attacker P2P packet must be ignored.
    let mut p2p = vec![0x7f, 0x00, 0x01];
    p2p.extend_from_slice(&0xAABB_CCDDu32.to_le_bytes());
    p2p.extend_from_slice(&[0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    attacker.send_to(&p2p, client_addr).unwrap();
    let mut buf = [0u8; 256];
    assert!(client.recv_media(&mut buf).unwrap().is_none());
    assert!(client.p2p_peer().is_none());
    assert!(client.p2p_confirmed.lock().unwrap().is_empty());

    // 2. Non-server ReqForward, RTCP, and relay media must be ignored.
    let forged_cam = build_req_forward_camera(200, &[1, 2, 3, 4], 1, true, 0);
    attacker.send_to(&forged_cam, client_addr).unwrap();
    assert!(client.recv_media(&mut buf).unwrap().is_none());
    assert_eq!(client.take_peer_camera_state(), None);

    let mut forged_media = vec![0x04];
    forged_media.extend_from_slice(&[0x80, 112, 0, 1, 0, 0, 0, 0, 0, 0, 0, 1]);
    attacker.send_to(&forged_media, client_addr).unwrap();
    assert!(client.recv_media(&mut buf).unwrap().is_none());

    // 3. Server EndCall with mismatched stream_id must be ignored.
    let mut wrong_sid_end = build_end_call_packet(100, &[9, 9, 9, 9], 0xAABB_CCDD);
    wrong_sid_end[0] = 0x02;
    server.send_to(&wrong_sid_end, client_addr).unwrap();
    assert!(client.recv_media(&mut buf).unwrap().is_none());
    assert!(!client.take_peer_ended());
}

#[test]
fn handshake_ignores_spoofed_source_and_mismatched_call_id() {
    let real_relay = UdpSocket::bind("127.0.0.1:0").unwrap();
    let real_addr = real_relay.local_addr().unwrap();
    let rogue = UdpSocket::bind("127.0.0.1:0").unwrap();

    let mut client = RelayClient::bind().unwrap();
    let client_addr = SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        client.local_port().unwrap(),
    );

    let rogue_reply = handshake_reply(0x1122_3344, 0x054A_AEA1, [9, 9, 9, 9], "203.0.113.9|1111");
    let bad_cid_reply = handshake_reply(0x1122_3344, 0xDEAD_BEEF, [8, 8, 8, 8], "203.0.113.8|2222");
    let good_reply = handshake_reply(0x1122_3344, 0x054A_AEA1, [1, 2, 3, 4], "203.0.113.7|4200");

    let t = thread::spawn(move || {
        let mut buf = [0u8; 256];
        let _ = real_relay.recv_from(&mut buf).unwrap(); // probe
        let (_n, from) = real_relay.recv_from(&mut buf).unwrap(); // init
        // Rogue off-path sender tries to hijack handshake first
        rogue.send_to(&rogue_reply, client_addr).unwrap();
        // Real relay sends wrong call_id first, then valid reply
        real_relay.send_to(&bad_cid_reply, from).unwrap();
        real_relay.send_to(&good_reply, from).unwrap();
    });

    let hs = client
        .handshake(
            &[real_addr],
            &InitParams {
                ssrc: 0x1122_3344,
                call_id: 0x054A_AEA1,
                caller: 0x0AAA_BBBB,
                session: &"S".repeat(154),
                mode: 1,
                byte18: 0x0b,
            },
            Duration::from_millis(800),
        )
        .unwrap();
    assert_eq!(hs.stream_id, [1, 2, 3, 4]);
    assert_eq!(client.server(), Some(real_addr));
    t.join().unwrap();
}
