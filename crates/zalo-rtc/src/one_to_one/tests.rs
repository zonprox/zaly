//! Migrated 1-on-1 VoIP unit tests from `call_engine.rs` and `call_video.rs`.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use tokio::sync::mpsc;
use zalo_protocol::voip::rtp::RtpPacket;

use crate::one_to_one::assembler::{
    H264Assembler, MAX_PENDING_PACKETS_PER_UNIT, MAX_PENDING_TOTAL_BYTES,
    MAX_PENDING_TOTAL_PACKETS, MAX_PENDING_UNIT_BYTES, MAX_PENDING_UNITS,
};
use crate::one_to_one::controls::set_screen_share;
use crate::one_to_one::manager::{
    ActiveCall, CallManager, Cmd, answer_response_error_code, collect_p2p_candidates,
    collect_relays, event_is_video, extract_short_uid_recursive,
};
use crate::one_to_one::outgoing::extend_data;
use crate::one_to_one::video_pipeline::{smooth_capture_us, start_video_pipe};

#[test]
fn extract_short_uid_handles_string_and_nested_params() {
    let v1 = json!({ "uidTo": "100589984" });
    assert_eq!(
        extract_short_uid_recursive(&v1, &["uidTo", "receiverId"]),
        100589984
    );

    let v2 = json!({ "params": "{\"receiverId\":\"200456789\"}" });
    assert_eq!(
        extract_short_uid_recursive(&v2, &["uidTo", "receiverId"]),
        200456789
    );

    let v3 = json!({ "params": { "calleeId": 300111222u64 } });
    assert_eq!(
        extract_short_uid_recursive(&v3, &["uidTo", "receiverId", "calleeId"]),
        300111222
    );

    // Long 19-digit UID must NOT truncate into a bogus u32 short UID.
    let v4 = json!({ "uidTo": "1000000000000000002" });
    assert_eq!(extract_short_uid_recursive(&v4, &["uidTo"]), 0);
}

#[test]
fn answer_response_unwrapped_data_defaults_to_ok() {
    assert_eq!(answer_response_error_code(&json!({})), 0);
    assert_eq!(answer_response_error_code(&json!({"status": 0})), 0);
    assert_eq!(answer_response_error_code(&json!({"error_code": 0})), 0);
    assert_eq!(answer_response_error_code(&json!({"error_code": 112})), 112);
}

#[test]
fn extend_data_disables_hevc_and_sets_call_type() {
    let ext = extend_data(&[], "192.168.1.5", 45000, None, true);
    let v: Value = serde_json::from_str(&ext).expect("valid json");
    assert_eq!(v["callType"], 1);
    assert_eq!(v["supportHevcDecode"], 0);
    assert_eq!(v["negoVidQual"], 1);
}

#[test]
fn collect_relays_and_p2p_unwrap_nested_json_strings_and_pipe_ports() {
    let params = json!({
        "rtpSerIp": "203.0.113.7:4200",
        "extraData": "{\"extendData\":\"{\\\"callType\\\":1,\\\"serverAddr\\\":[{\\\"rtp\\\":\\\"198.51.100.1|4200\\\"}],\\\"p2p\\\":[{\\\"ip\\\":\\\"192.168.1.25\\\",\\\"port\\\":51234}]}\"}"
    });
    let relays = collect_relays(&params);
    assert_eq!(
        relays.first().map(|a| a.to_string()).as_deref(),
        Some("203.0.113.7:4200")
    );
    assert!(relays.iter().any(|a| a.to_string() == "198.51.100.1:4200"));
    let nested_only = json!({
        "extendData": "{\"serverAddr\":[{\"rtp\":\"198.51.100.1|4200\"}],\"rtpAddress\":\"203.0.113.7:4200\",\"p2p\":[{\"ip\":\"192.168.1.25\",\"port\":\"51234\"}]}"
    });
    let r2 = collect_relays(&nested_only);
    assert_eq!(r2[0].to_string(), "198.51.100.1:4200");
    assert_eq!(r2[1].to_string(), "203.0.113.7:4200");
    let p2p = collect_p2p_candidates(&params);
    assert_eq!(p2p.len(), 1);
    assert_eq!(p2p[0].to_string(), "192.168.1.25:51234");
    assert!(event_is_video(&params));
}

#[tokio::test]
async fn set_screen_share_rejects_when_no_call_or_pending_portal() {
    let mgr = Arc::new(CallManager::default());

    let err_idle = set_screen_share(&mgr, true)
        .await
        .expect_err("idle call must fail");
    assert!(err_idle.contains("active"), "unexpected err: {err_idle}");

    let err_stop = set_screen_share(&mgr, false)
        .await
        .expect_err("stop while idle must fail");
    assert!(err_stop.contains("active"), "unexpected err: {err_stop}");

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    {
        let mut cur = mgr.current.lock().unwrap();
        *cur = Some(ActiveCall {
            call_id: 4242,
            peer_uid: "u1".into(),
            cmd: cmd_tx,
            muted: Arc::new(AtomicBool::new(false)),
            cam_on: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(AtomicBool::new(false)),
        });
    }
    mgr.screen_share_pending.store(true, Ordering::SeqCst);
    let err_pending = set_screen_share(&mgr, true)
        .await
        .expect_err("pending picker must block concurrent request");
    assert!(
        err_pending.contains("picker"),
        "unexpected err: {err_pending}"
    );
    mgr.screen_share_pending.store(false, Ordering::SeqCst);

    let ok_stop = set_screen_share(&mgr, false)
        .await
        .expect("stop while active must succeed");
    assert!(!ok_stop);
    assert!(matches!(cmd_rx.try_recv(), Ok(Cmd::ScreenShareStop)));
}

#[test]
fn h264_assembler_drops_truncated_zrtc_fragment_without_end_flag() {
    let mut asm = H264Assembler::default();
    let frag1 = RtpPacket {
        payload_type: 97,
        marker: false,
        seq: 10,
        timestamp: 90_000,
        ssrc: 100589984,
        ext_counter: 0,
        payload: vec![0x1c, 0x80, 0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x01],
    };
    let (out1, _) = asm.push(frag1, 0);
    assert!(out1.is_empty());

    let complete_next = RtpPacket {
        payload_type: 97,
        marker: true,
        seq: 12,
        timestamp: 93_000,
        ssrc: 100589984,
        ext_counter: 1,
        payload: vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x02],
    };
    let (out2, _gap2) = asm.push(complete_next, 0);
    assert_eq!(out2.len(), 1);
    assert_eq!(
        out2[0].annexb,
        vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x02]
    );

    let next_after_window = RtpPacket {
        payload_type: 97,
        marker: true,
        seq: 13,
        timestamp: 96_000,
        ssrc: 100589984,
        ext_counter: 2,
        payload: vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x03],
    };
    let (out3, gap3) = asm.push(next_after_window, 0);
    assert_eq!(out3.len(), 1);
    assert!(gap3);
    assert_eq!(
        out3[0].annexb,
        vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x03]
    );
}

#[test]
fn smooth_capture_us_eliminates_pipe_burst_jitter() {
    let step = 50_000;
    let t0 = smooth_capture_us(None, 100_000, step);
    assert_eq!(t0, 100_000);
    let t1 = smooth_capture_us(Some(t0), 100_100, step);
    assert_eq!(t1, 115_000);
    let t2 = smooth_capture_us(Some(t1), 215_000, step);
    assert_eq!(t2, 215_000);
}

#[test]
fn h264_assembler_handles_interleaved_pt100_skipped_seq() {
    let mut asm = H264Assembler::default();
    let p1 = RtpPacket {
        payload_type: 97,
        marker: false,
        seq: 100,
        timestamp: 90_000,
        ssrc: 2002,
        ext_counter: 1,
        payload: vec![0x1c, 0x80, 0x00, 0x00, 0x00, 0x01, 0x41, 0x9a],
    };
    let (out1, _) = asm.push(p1, 0);
    assert!(out1.is_empty());

    asm.note_skipped_seq(101);

    let p2 = RtpPacket {
        payload_type: 97,
        marker: true,
        seq: 102,
        timestamp: 90_000,
        ssrc: 2002,
        ext_counter: 3,
        payload: vec![0x1c, 0x40, 0xaa, 0xbb],
    };
    let (out2, gap2) = asm.push(p2, 0);
    assert_eq!(out2.len(), 1);
    assert!(!gap2);
    assert_eq!(
        out2[0].annexb,
        vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0xaa, 0xbb]
    );
}

const STATIC_H264_16X16_ANNEXB: &[u8] = &[
    0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0xd0, 0x0b, 0x8c, 0x69, 0xc8, 0x07, 0x84, 0x42, 0x35, 0x00,
    0x00, 0x00, 0x01, 0x68, 0xce, 0x3c, 0x80, 0x00, 0x00, 0x00, 0x01, 0x65, 0xb8, 0x00, 0x04, 0x09,
    0xff, 0xff, 0xf8, 0x22, 0x8a, 0x00, 0x02, 0x0b, 0xfe, 0x38, 0x00, 0x08, 0x6f, 0xc7, 0x00, 0x01,
    0x0d, 0xfc,
];

struct VideoPipeTestHost {
    dir: std::path::PathBuf,
    events: std::sync::Mutex<Vec<zalo_domain::events::DomainEvent>>,
}

impl crate::host::RtcHost for VideoPipeTestHost {
    fn data_dir(&self) -> &std::path::Path {
        &self.dir
    }

    fn session_snapshot(&self) -> Result<crate::host::SessionSnapshot, String> {
        Err("no session".into())
    }

    fn get_setting(&self, _key: &str) -> Option<String> {
        None
    }

    fn set_setting(&self, _key: &str, _value: &str) {}

    fn emit_event(&self, event: zalo_domain::events::DomainEvent) {
        if let Ok(mut guard) = self.events.lock() {
            guard.push(event);
        }
    }

    fn record_group_call_log(&self, _msg: &crate::host::CallHistoryMsg) -> bool {
        false
    }

    fn is_one_to_one_active(&self) -> bool {
        false
    }

    fn is_group_active(&self) -> bool {
        false
    }
}

#[test]
fn h264_video_decoder_decodes_static_annexb_and_video_pipe_drops_hevc() {
    assert!(zalo_media::decode::LiveVideoDecoder::is_available());
    assert!(zalo_media::decode::LiveVideoDecoder::new(true).is_err());

    let mut dec = zalo_media::decode::LiveVideoDecoder::new(false).expect("h264 decoder");
    let frame = dec
        .decode_rgba_scaled(STATIC_H264_16X16_ANNEXB, 960)
        .expect("static SPS+PPS+IDR must decode");
    assert_eq!(frame.width, 16);
    assert_eq!(frame.height, 16);
    assert_eq!(frame.rgba.len(), 16 * 16 * 4);

    // Verify `start_video_pipe` drops `hevc == true` frames and decodes H.264 frames.
    let host = Arc::new(VideoPipeTestHost {
        dir: std::env::temp_dir(),
        events: std::sync::Mutex::new(Vec::new()),
    });
    let frames = Arc::new(crate::frame_hub::FrameHub::default());
    let stop = Arc::new(AtomicBool::new(false));
    let tx = start_video_pipe(host.clone(), frames, 99, stop.clone()).expect("video pipe");

    tx.send((STATIC_H264_16X16_ANNEXB.to_vec(), true))
        .expect("send hevc");
    std::thread::sleep(std::time::Duration::from_millis(60));
    assert!(
        host.events.lock().unwrap().is_empty(),
        "HEVC frames must be dropped cleanly"
    );

    tx.send((STATIC_H264_16X16_ANNEXB.to_vec(), false))
        .expect("send h264");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if !host.events.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    stop.store(true, Ordering::Relaxed);

    let emitted = host.events.lock().unwrap();
    assert_eq!(emitted.len(), 1);
    assert!(matches!(
        emitted[0],
        zalo_domain::events::DomainEvent::CallVideoFrame {
            call_id: 99,
            width: 16,
            height: 16,
            is_local: false,
            ..
        }
    ));
}

fn make_incomplete_pkt(seq: u16, ts: u32, payload_len: usize) -> RtpPacket {
    let mut payload = vec![0x1c, 0x00];
    if payload_len > 2 {
        payload.resize(payload_len, 0xaa);
    } else {
        payload.truncate(payload_len);
    }
    RtpPacket {
        payload_type: 97,
        marker: false,
        seq,
        timestamp: ts,
        ssrc: 4242,
        ext_counter: 0,
        payload,
    }
}

#[test]
fn h264_assembler_rejects_oversized_single_packet_and_tracks_duplicates() {
    let mut asm = H264Assembler::default();

    let (out_big, gap_big, lost_big) =
        asm.push_with_loss(make_incomplete_pkt(1, 1000, MAX_PENDING_UNIT_BYTES + 1), 0);
    assert!(out_big.is_empty());
    assert!(gap_big);
    assert!(lost_big);
    assert_eq!(asm.pending_unit_count(), 0);
    assert_eq!(asm.pending_packet_count(), 0);
    assert_eq!(asm.pending_bytes(), 0);

    // Insert packet then replace with duplicate ext_seq of a different size.
    let (out1, gap1, lost1) = asm.push_with_loss(make_incomplete_pkt(10, 2000, 128), 0);
    assert!(out1.is_empty());
    assert!(!gap1);
    assert!(!lost1);
    assert_eq!(asm.pending_unit_count(), 1);
    assert_eq!(asm.pending_packet_count(), 1);
    assert_eq!(asm.pending_bytes(), 128);

    let (out2, gap2, lost2) = asm.push_with_loss(make_incomplete_pkt(10, 2000, 64), 0);
    assert!(out2.is_empty());
    assert!(!gap2);
    assert!(!lost2);
    assert_eq!(asm.pending_unit_count(), 1);
    assert_eq!(asm.pending_packet_count(), 1);
    assert_eq!(asm.pending_bytes(), 64);

    asm.reset();
    assert_eq!(asm.pending_unit_count(), 0);
    assert_eq!(asm.pending_packet_count(), 0);
    assert_eq!(asm.pending_bytes(), 0);
}

#[test]
fn h264_assembler_evicts_per_unit_packet_and_byte_overflow() {
    let mut asm = H264Assembler::default();

    // Fill unit 1000 up to MAX_PENDING_PACKETS_PER_UNIT without completing it.
    for i in 0..MAX_PENDING_PACKETS_PER_UNIT {
        let (_, gap, lost) = asm.push_with_loss(make_incomplete_pkt(i as u16, 1000, 16), 0);
        assert!(!gap);
        assert!(!lost);
    }
    assert_eq!(asm.pending_unit_count(), 1);
    assert_eq!(asm.pending_packet_count(), MAX_PENDING_PACKETS_PER_UNIT);
    assert_eq!(asm.pending_bytes(), MAX_PENDING_PACKETS_PER_UNIT * 16);

    // One more packet in unit 1000 overflows MAX_PENDING_PACKETS_PER_UNIT and evicts that unit.
    let (out, gap, lost) = asm.push_with_loss(
        make_incomplete_pkt(MAX_PENDING_PACKETS_PER_UNIT as u16, 1000, 16),
        0,
    );
    assert!(out.is_empty());
    assert!(gap);
    assert!(lost);
    assert_eq!(asm.pending_unit_count(), 0);
    assert_eq!(asm.pending_packet_count(), 0);
    assert_eq!(asm.pending_bytes(), 0);

    // Keep a small healthy pending unit, then overflow a second unit by byte budget (> 2 MiB).
    asm.push_with_loss(make_incomplete_pkt(1, 2000, 32), 0);
    assert_eq!(asm.pending_unit_count(), 1);
    assert_eq!(asm.pending_packet_count(), 1);
    assert_eq!(asm.pending_bytes(), 32);

    asm.push_with_loss(make_incomplete_pkt(10, 3000, 1_500_000), 0);
    let (out_byte, gap_byte, lost_byte) =
        asm.push_with_loss(make_incomplete_pkt(11, 3000, 700_000), 0);
    assert!(out_byte.is_empty());
    assert!(gap_byte);
    assert!(lost_byte);
    assert_eq!(asm.pending_unit_count(), 1);
    assert_eq!(asm.pending_packet_count(), 1);
    assert_eq!(asm.pending_bytes(), 32);
}

#[test]
fn h264_assembler_bounds_global_units_packets_and_bytes_under_loss() {
    // 1. Unit cap (> MAX_PENDING_UNITS = 4)
    let mut asm = H264Assembler::default();
    for u in 0..10u32 {
        asm.push_with_loss(make_incomplete_pkt((u * 10) as u16, 1000 + u * 90, 64), 0);
        assert!(asm.pending_unit_count() <= MAX_PENDING_UNITS);
    }
    assert_eq!(asm.pending_unit_count(), MAX_PENDING_UNITS);
    assert_eq!(asm.pending_packet_count(), MAX_PENDING_UNITS);
    assert_eq!(asm.pending_bytes(), MAX_PENDING_UNITS * 64);

    // 2. Global packet cap (> MAX_PENDING_TOTAL_PACKETS = 1024) across <= 4 units
    let mut asm_pkts = H264Assembler::default();
    for u in 0..3u32 {
        for p in 0..400u16 {
            let seq = (u as u16) * 500 + p;
            asm_pkts.push_with_loss(make_incomplete_pkt(seq, 10_000 + u * 90, 16), 0);
            assert!(asm_pkts.pending_unit_count() <= MAX_PENDING_UNITS);
            assert!(asm_pkts.pending_packet_count() <= MAX_PENDING_TOTAL_PACKETS);
        }
    }
    assert_eq!(asm_pkts.pending_unit_count(), 2);
    assert_eq!(asm_pkts.pending_packet_count(), 800);
    assert_eq!(asm_pkts.pending_bytes(), 800 * 16);

    // 3. Global byte cap (> MAX_PENDING_TOTAL_BYTES = 4 MiB) across <= 4 units
    let mut asm_bytes = H264Assembler::default();
    for u in 0..3u32 {
        // 3 packets * 500 KiB = 1.5 MiB per unit (below 2 MiB per-unit limit);
        // 3 units = 4.5 MiB > 4 MiB global limit.
        for p in 0..3u16 {
            let seq = (u as u16) * 10 + p;
            asm_bytes.push_with_loss(make_incomplete_pkt(seq, 20_000 + u * 90, 500 * 1024), 0);
            assert!(asm_bytes.pending_unit_count() <= MAX_PENDING_UNITS);
            assert!(asm_bytes.pending_bytes() <= MAX_PENDING_TOTAL_BYTES);
        }
    }
    assert_eq!(asm_bytes.pending_unit_count(), 2);
    assert_eq!(asm_bytes.pending_packet_count(), 6);
    assert_eq!(asm_bytes.pending_bytes(), 3_000 * 1024);
}

#[test]
fn h264_assembler_zeroes_pending_counts_after_assembly_and_stale_sweep() {
    let mut asm = H264Assembler::default();

    // Push an incomplete unit (seq 10, ts 1000) that will become stale.
    let (out1, gap1, lost1) = asm.push_with_loss(make_incomplete_pkt(10, 1000, 48), 0);
    assert!(out1.is_empty());
    assert!(!gap1);
    assert!(!lost1);
    assert_eq!(asm.pending_unit_count(), 1);
    assert_eq!(asm.pending_packet_count(), 1);
    assert_eq!(asm.pending_bytes(), 48);

    // Push a complete unit (seq 14, ts 2000, marker=true) so unit 1000 is swept as stale.
    let complete = RtpPacket {
        payload_type: 97,
        marker: true,
        seq: 14,
        timestamp: 2000,
        ssrc: 4242,
        ext_counter: 1,
        payload: vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9a, 0x02],
    };
    let (out2, gap2, lost2) = asm.push_with_loss(complete, 0);
    assert_eq!(out2.len(), 1);
    assert!(gap2);
    assert!(lost2);
    assert_eq!(asm.pending_unit_count(), 0);
    assert_eq!(asm.pending_packet_count(), 0);
    assert_eq!(asm.pending_bytes(), 0);
}

#[test]
fn redaction_and_log_sanitization_omit_prefixes_shapes_and_control_chars() {
    use crate::config::{CallDebugConfig, sanitize_log_text};
    use crate::one_to_one::manager::{call_engine_redact, redact_long_strings, short_key};

    assert!(!CallDebugConfig::default().verbose_answer);

    let secret = "SuperSecretSrtpKey0123456789AB";
    let sk = short_key(secret);
    assert!(
        !sk.contains("SuperS"),
        "short_key must not leak prefix: {sk}"
    );
    assert!(sk.contains("REDACTED"));

    let mut payload = json!({
        "data": {
            "zrtc_config": {
                "srtpKey": secret,
                "sessId": "SessionSecretTokenValue0123456789ABCDEF"
            },
            "nested": "{\"mediaKey\":\"0123456789abcdefghijklmnopqrst\",\"normal\":\"ok\"}"
        }
    });
    let mut payload2 = payload.clone();
    call_engine_redact(&mut payload);
    let dumped = payload.to_string();
    assert!(!dumped.contains("SuperS"));
    assert!(!dumped.contains("SessionS"));
    assert!(!dumped.contains("012345"));
    assert!(dumped.contains("[REDACTED]"));

    redact_long_strings(&mut payload2);
    let dumped2 = payload2.to_string();
    assert!(!dumped2.contains("SuperS"));
    assert!(!dumped2.contains("012345"));

    let dirty = "ws act=ring\r\n[FAKE] injected\x1b[31mred\x1b[0m";
    let clean = sanitize_log_text(dirty);
    assert!(!clean.contains('\r'));
    assert!(!clean.contains('\n'));
    assert!(!clean.contains('\x1b'));
}

#[test]
fn collect_relays_and_p2p_filter_ssrf_and_bound_candidates() {
    let mut p2p_arr = Vec::new();
    p2p_arr.push(json!({"ip": "127.0.0.1", "port": 5000}));
    p2p_arr.push(json!({"ip": "169.254.169.254", "port": 5001}));
    p2p_arr.push(json!({"ip": "0.0.0.0", "port": 5002}));
    p2p_arr.push(json!({"ip": "224.0.0.1", "port": 5003}));
    for i in 10..40u16 {
        p2p_arr.push(json!({"ip": format!("192.168.1.{i}"), "port": 40_000 + i}));
    }
    let v = json!({
        "serverAddr": [
            {"rtp": "127.0.0.1:4200"},
            {"rtp": "10.0.0.1:4200"},
            {"rtp": "169.254.169.254:4200"},
            {"rtp": "171.244.25.87:4200"}
        ],
        "p2p": p2p_arr
    });
    let relays = collect_relays(&v);
    assert_eq!(relays, vec!["171.244.25.87:4200".parse().unwrap()]);
    let p2p = collect_p2p_candidates(&v);
    assert_eq!(p2p.len(), 16);
    assert!(p2p.iter().all(|a| !a.ip().is_loopback()));
}

#[tokio::test]
async fn one_to_one_controls_enforce_csprng_sender_uid_and_non_overwrite() {
    use std::collections::HashMap;
    use std::sync::Mutex;

    struct StatefulHost {
        dir: std::path::PathBuf,
        uid: Mutex<String>,
        settings: Mutex<HashMap<String, String>>,
        events: Mutex<Vec<zalo_domain::events::DomainEvent>>,
    }
    impl crate::host::RtcHost for StatefulHost {
        fn data_dir(&self) -> &std::path::Path {
            &self.dir
        }
        fn session_snapshot(&self) -> Result<crate::host::SessionSnapshot, String> {
            Ok(crate::host::SessionSnapshot {
                uid: self.uid.lock().unwrap().clone(),
                secret_key: "sec".into(),
                imei: "imei".into(),
                cookies: "ck".into(),
                service_map: json!({}),
                zpw_ws: vec![],
            })
        }
        fn get_setting(&self, key: &str) -> Option<String> {
            self.settings.lock().unwrap().get(key).cloned()
        }
        fn set_setting(&self, key: &str, value: &str) {
            self.settings
                .lock()
                .unwrap()
                .insert(key.to_string(), value.to_string());
        }
        fn emit_event(&self, event: zalo_domain::events::DomainEvent) {
            self.events.lock().unwrap().push(event);
        }
        fn record_group_call_log(&self, _msg: &crate::host::CallHistoryMsg) -> bool {
            false
        }
        fn is_one_to_one_active(&self) -> bool {
            false
        }
        fn is_group_active(&self) -> bool {
            false
        }
    }

    let dir = std::env::temp_dir().join(format!("zalo-rtc-1v1-ctrl-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let host: Arc<dyn crate::host::RtcHost> = Arc::new(StatefulHost {
        dir: dir.clone(),
        uid: Mutex::new("900000000000000001".into()),
        settings: Mutex::new(HashMap::new()),
        events: Mutex::new(Vec::new()),
    });
    let mgr = Arc::new(CallManager::default());

    // 1. CSPRNG call_id generation stays in range and differs across consecutive invites.
    let c1 = crate::one_to_one::controls::invite(&host, &mgr, "peer1", false).unwrap();
    assert!((1_000_000_000..2_000_000_000).contains(&c1));
    assert!(mgr.hangup());
    assert!(
        mgr.current
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .cancel
            .load(Ordering::Acquire)
    );
    *mgr.current.lock().unwrap() = None;

    let c2 = crate::one_to_one::controls::invite(&host, &mgr, "peer1", false).unwrap();
    assert!((1_000_000_000..2_000_000_000).contains(&c2));
    assert_ne!(c1, c2);
    *mgr.current.lock().unwrap() = None;

    let wrap = |act: &str, data: serde_json::Value| {
        json!({
            "data": {
                "controls": [{
                    "content": {
                        "act_type": "voip",
                        "act": act,
                        "data": data.to_string(),
                    }
                }]
            }
        })
    };

    // 2. Incoming VoIP WS event must NOT poison short_uid from ev.data.uidTo.
    let incoming_1 = wrap(
        "request",
        json!({
            "callId": "111222333",
            "uidFrom": "1001",
            "uidN": "peer_a",
            "uidTo": "999888777",
            "callType": 0,
            "rtpSerIp": "171.244.25.87:4200",
            "session": "S".repeat(120)
        }),
    );
    crate::one_to_one::controls::handle_ws_event(&host, &mgr, &incoming_1);
    assert_eq!(crate::host::cached_short_uid(host.as_ref()), None);
    assert_eq!(mgr.incoming().map(|i| i.call_id), Some(111222333));

    // 3. Spoofed cancel from unrelated user must be ignored.
    let spoof_cancel = wrap(
        "cancel",
        json!({
            "callId": "111222333",
            "uidFrom": "7777",
            "uidN": "attacker"
        }),
    );
    crate::one_to_one::controls::handle_ws_event(&host, &mgr, &spoof_cancel);
    assert_eq!(mgr.incoming().map(|i| i.call_id), Some(111222333));

    // 4. Second concurrent incoming call must NOT overwrite mgr.incoming, and decline(wrong_id)
    // must preserve the original ringing call.
    let incoming_2 = wrap(
        "request",
        json!({
            "callId": "444555666",
            "uidFrom": "2002",
            "uidN": "peer_b",
            "callType": 1,
            "rtpSerIp": "171.244.25.87:4200",
            "session": "S".repeat(120)
        }),
    );
    crate::one_to_one::controls::handle_ws_event(&host, &mgr, &incoming_2);
    assert_eq!(mgr.incoming().map(|i| i.call_id), Some(111222333));
    crate::one_to_one::controls::decline(&host, &mgr, 444555666);
    assert_eq!(mgr.incoming().map(|i| i.call_id), Some(111222333));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn one_to_one_noise_suppression_and_video_effects_commands_queue_cleanly() {
    use zalo_domain::model::call::{VideoEffectsConfig, VideoFilter, VirtualBgMode};

    let mgr = Arc::new(CallManager::default());
    assert!(!crate::one_to_one::set_noise_suppression(&mgr, false));
    assert!(!crate::one_to_one::set_video_effects(
        &mgr,
        VideoEffectsConfig::default()
    ));

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    {
        let mut cur = mgr.current.lock().unwrap();
        *cur = Some(ActiveCall {
            call_id: 777,
            peer_uid: "u1".into(),
            cmd: cmd_tx,
            muted: Arc::new(AtomicBool::new(false)),
            cam_on: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(AtomicBool::new(false)),
        });
    }
    assert!(crate::one_to_one::set_noise_suppression(&mgr, false));
    let fx = VideoEffectsConfig {
        mirror: false,
        filter: VideoFilter::Warm,
        virtual_bg: VirtualBgMode::BlurLight,
        custom_bg_path: None,
    };
    assert!(crate::one_to_one::set_video_effects(&mgr, fx.clone()));

    assert!(matches!(
        cmd_rx.try_recv(),
        Ok(Cmd::SetNoiseSuppression(false))
    ));
    match cmd_rx.try_recv() {
        Ok(Cmd::SetVideoEffects(got)) => assert_eq!(got, fx),
        other => panic!("expected SetVideoEffects, got {}", other.is_ok()),
    }
}

struct BusyCamTestHost {
    dir: std::path::PathBuf,
    cam_override: String,
    events: std::sync::Mutex<Vec<zalo_domain::events::DomainEvent>>,
}

impl crate::host::RtcHost for BusyCamTestHost {
    fn data_dir(&self) -> &std::path::Path {
        &self.dir
    }

    fn session_snapshot(&self) -> Result<crate::host::SessionSnapshot, String> {
        Err("no session".into())
    }

    fn get_setting(&self, _key: &str) -> Option<String> {
        None
    }

    fn set_setting(&self, _key: &str, _value: &str) {}

    fn emit_event(&self, event: zalo_domain::events::DomainEvent) {
        if let Ok(mut guard) = self.events.lock() {
            guard.push(event);
        }
    }

    fn record_group_call_log(&self, _msg: &crate::host::CallHistoryMsg) -> bool {
        false
    }

    fn is_one_to_one_active(&self) -> bool {
        false
    }

    fn is_group_active(&self) -> bool {
        false
    }

    fn core_config(&self) -> zalo_domain::config::ZaloCoreConfig {
        let mut map = std::collections::BTreeMap::new();
        map.insert("ZALY_CAMERA".to_string(), self.cam_override.clone());
        zalo_domain::config::ZaloCoreConfig::from_map(&map)
    }
}

#[test]
fn one_to_one_camera_busy_emits_call_camera_error_and_resets_cam_on() {
    use zalo_domain::events::DomainEvent;
    use zalo_domain::model::call::VideoEffectsConfig;
    use zalo_protocol::voip::relay::RelayClient;
    use zalo_protocol::voip::transport::MediaTransport;

    use crate::one_to_one::video_pipeline::{Capture1v1Params, start_capture_with_preview_checked};

    let relay = Arc::new(RelayClient::bind().expect("bind relay"));
    let transport = Arc::new(
        MediaTransport::new(
            relay,
            "127.0.0.1:9".parse().unwrap(),
            &"A".repeat(32),
            1001,
            1001,
        )
        .expect("transport"),
    );

    let mgr = Arc::new(CallManager::default());
    let (cmd_tx, _cmd_rx) = mpsc::unbounded_channel();
    let cam_on = Arc::new(AtomicBool::new(true));
    {
        let mut cur = mgr.current.lock().unwrap();
        *cur = Some(ActiveCall {
            call_id: 999,
            peer_uid: "u2".into(),
            cmd: cmd_tx,
            muted: Arc::new(AtomicBool::new(false)),
            cam_on: cam_on.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
        });
    }
    assert!(mgr.is_cam_on());

    let host = Arc::new(BusyCamTestHost {
        dir: std::env::temp_dir(),
        cam_override: "/nonexistent/zaly_busy_camera_1v1".into(),
        events: std::sync::Mutex::new(Vec::new()),
    });
    let frames = Arc::new(crate::frame_hub::FrameHub::default());
    frames.store_rgb("1v1-local", 2, 2, vec![128; 12]);
    assert!(frames.get("1v1-local").is_some());

    let stop = Arc::new(AtomicBool::new(false));
    let cam_flag_cb = cam_on.clone();
    start_capture_with_preview_checked(Capture1v1Params {
        host: host.clone(),
        frames: frames.clone(),
        call_id: 999,
        transport,
        stop: stop.clone(),
        fps: 20,
        effects: Arc::new(std::sync::Mutex::new(VideoEffectsConfig::default())),
        on_camera_error: Some(Arc::new(move |_reason| {
            cam_flag_cb.store(false, Ordering::Release);
        })),
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let has_err = host.events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                DomainEvent::CallCameraError {
                    call_id: Some(cid),
                    ..
                } if cid == "999"
            )
        });
        if has_err {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for DomainEvent::CallCameraError"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    stop.store(true, Ordering::Relaxed);

    assert!(!mgr.is_cam_on(), "CallManager cam_on must reset to false");
    assert!(
        frames.get("1v1-local").is_none(),
        "local preview frame must be cleared on camera error"
    );
    let events = host.events.lock().unwrap();
    assert!(events.iter().any(|ev| matches!(
        ev,
        DomainEvent::CallVideoFrame {
            call_id: 999,
            slot,
            seq: 0,
            width: 0,
            height: 0,
            is_local: true,
        } if slot == "1v1-local"
    )));
}

#[test]
fn sync_cam_on_from_flag_clears_transient_cam_on_before_connected_snapshot() {
    use crate::one_to_one::media_loop::sync_cam_on_from_flag;

    let cam_on_flag = AtomicBool::new(false);
    let mut cam_on = true;
    sync_cam_on_from_flag(false, &mut cam_on, &cam_on_flag);
    assert!(
        !cam_on,
        "local cam_on must clear immediately if cam_on_flag failed during setup"
    );

    // During screen sharing, camera error flag must not clear screen-share cam_on state.
    let mut cam_on_screen = true;
    sync_cam_on_from_flag(true, &mut cam_on_screen, &cam_on_flag);
    assert!(cam_on_screen);
}
