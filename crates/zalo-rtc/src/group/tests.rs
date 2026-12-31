//! Migrated group engine & media unit tests from `group_engine.rs` and `group_media.rs`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;
use zalo_domain::config::ZaloCoreConfig;
use zalo_domain::events::DomainEvent;
use zalo_domain::model::call::GroupCallState;
use zalo_protocol::voip::srtp::SrtpKey;

use crate::group::audio_crypto::{
    AudioPeerMode, GroupAudioCrypto, group_member_uids, is_plausible_voip_opus,
    subscriber_config_with, zaly_publish_layers,
};
use crate::group::controls::{set_camera, set_screen_share};
use crate::group::http_helpers::{collect_short_uids_from_response, normalize_group_http_payload};
use crate::group::manager::{
    GroupManager, Inner, record_group_call_badge, stop_media, stop_screen_share_in_state,
};
use crate::group::media_info::GroupMember;
use crate::group::ring::GroupRing;
use crate::group::roster::GroupCall;
use crate::host::{CallHistoryMsg, RtcHost, SessionSnapshot};

struct TestHost {
    dir: PathBuf,
}

impl RtcHost for TestHost {
    fn data_dir(&self) -> &Path {
        &self.dir
    }
    fn session_snapshot(&self) -> Result<SessionSnapshot, String> {
        Err("no session".into())
    }
    fn get_setting(&self, _key: &str) -> Option<String> {
        None
    }
    fn set_setting(&self, _key: &str, _value: &str) {}
    fn emit_event(&self, _event: DomainEvent) {}
    fn record_group_call_log(&self, _msg: &CallHistoryMsg) -> bool {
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
fn normalize_group_http_payload_lowercases_wire_state_fields() {
    let ping = json!({
        "callId": 123,
        "hostCall": 456,
        "userId": 789,
        "callState": 3,
        "audioState": 0,
        "videoState": 1,
        "params": ""
    });
    for op in [12097u32, 12098, 12043, 12044] {
        let norm = normalize_group_http_payload(op, &ping);
        assert_eq!(norm["callstate"], 3);
        assert_eq!(norm["audiostate"], 0);
        assert_eq!(norm["videostate"], 1);
        assert!(norm.get("callState").is_none());
        assert!(norm.get("audioState").is_none());
        assert!(norm.get("videoState").is_none());
    }
    let unchanged = normalize_group_http_payload(12433, &ping);
    assert_eq!(unchanged["callState"], 3);
}

#[test]
fn collect_short_uids_extracts_nested_params_noise_and_to_id() {
    let resp = json!({
        "error_code": 0,
        "data": {
            "params": json!({
                "toId": [100589984u64, "200689985"],
                "noise": {
                    "1000000000000000001": 100589984u64,
                    "2299030532497728608": 300789986u64
                }
            }).to_string()
        }
    });
    let shorts = collect_short_uids_from_response(&resp);
    assert_eq!(shorts, vec!["100589984", "200689985", "300789986"]);
}

#[test]
fn snapshot_during_calling_marks_self_and_cam_on() {
    let mgr = GroupManager::default();
    let ring = GroupRing::new_outgoing(
        1_500_000_001,
        "559422071561687871".to_string(),
        "Dép lào".to_string(),
        String::new(),
        466795960,
        true,
        vec![GroupMember {
            id: "1199030532497728607".to_string(),
            name: "Minh Anh".to_string(),
            avatar: String::new(),
            call_state: Some(1),
            audio: Some(1),
            video: Some(1),
            join_time: None,
        }],
    );
    {
        let mut st = mgr.lock().unwrap();
        st.ring = Some(ring);
        st.phase = "calling".into();
        st.cam_on = true;
        st.started_ms = 12345;
    }
    let snap = mgr.snapshot().expect("snapshot in calling");
    assert_eq!(snap.state, GroupCallState::Calling);
    assert!(snap.cam_on);
    assert_eq!(snap.started_ms, 12345);
    let me = snap
        .members
        .iter()
        .find(|m| m.me)
        .expect("self member must have me=true during calling");
    assert_eq!(me.id, "466795960");
    assert!(me.video);
    let peer = snap.members.iter().find(|m| !m.me).expect("invited peer");
    assert!(!peer.video);
}

#[test]
fn stop_media_clears_early_preview_flags_and_sink() {
    let mgr = GroupManager::default();
    let mut st = Inner::default();
    let cam_stop = Arc::new(AtomicBool::new(false));
    let call_stop = Arc::new(AtomicBool::new(false));
    let (tx, _rx) = std::sync::mpsc::sync_channel(1);
    *st.video_sink.lock().unwrap() = Some(tx);
    st.cam_stop = Some(cam_stop.clone());
    st.call_stop = Some(call_stop.clone());
    st.cam_capture_started = true;
    st.sharing_screen = true;
    st.screen_share_pending = true;
    st.cam_before_screen = true;
    let screen_stop = Arc::new(AtomicBool::new(false));
    st.screen_stop = Some(screen_stop.clone());
    stop_media(&mut st, &mgr.frames);
    assert!(cam_stop.load(Ordering::Relaxed));
    assert!(screen_stop.load(Ordering::Relaxed));
    assert!(call_stop.load(Ordering::Relaxed));
    assert!(!st.cam_capture_started);
    assert!(!st.sharing_screen);
    assert!(!st.screen_share_pending);
    assert!(!st.cam_before_screen);
    assert!(st.video_sink.lock().unwrap().is_none());
}

#[test]
fn stop_screen_share_in_state_disables_screen_and_builds_off_payload() {
    let mut st = Inner::default();
    let ring = GroupRing::new_outgoing(
        1_234_567_890,
        "511554024108118419".to_string(),
        "Nhóm test".to_string(),
        String::new(),
        466795960,
        true,
        vec![],
    );
    st.call = Some(GroupCall::new(ring, 1000));
    st.sharing_screen = true;
    st.cam_before_screen = true;
    let scr_stop = Arc::new(AtomicBool::new(false));
    st.screen_stop = Some(scr_stop.clone());

    let (ss_payload, portal) = stop_screen_share_in_state(&mut st);
    assert!(portal.is_none());
    assert!(scr_stop.load(Ordering::Relaxed));
    assert!(!st.sharing_screen);
    assert!(!st.cam_before_screen);
    assert!(st.screen_stop.is_none());
    let ss = ss_payload.expect("sharescreen(false) payload");
    assert_eq!(ss["status"], 0);
}

#[tokio::test]
async fn set_camera_stops_active_screen_share_and_rejects_concurrent_portal() {
    let dir =
        std::env::temp_dir().join(format!("zalo-rtc-grp-screen-mutex-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let host: Arc<dyn RtcHost> = Arc::new(TestHost { dir: dir.clone() });
    let mgr = Arc::new(GroupManager::default());

    let ring = GroupRing::new_outgoing(
        9_876_543_210,
        "511554024108118419".to_string(),
        "Nhóm test".to_string(),
        String::new(),
        466795960,
        true,
        vec![],
    );
    let scr_stop = Arc::new(AtomicBool::new(false));
    {
        let mut st = mgr.lock().unwrap();
        st.call = Some(GroupCall::new(ring, 1000));
        st.sharing_screen = true;
        st.cam_on = true;
        st.cam_before_screen = true;
        st.screen_stop = Some(scr_stop.clone());
        st.generation = mgr.next_gen();
    }

    set_camera(&host, &mgr, false)
        .await
        .expect("set_camera(false)");
    assert!(scr_stop.load(Ordering::Relaxed));
    {
        let st = mgr.lock().unwrap();
        assert!(!st.sharing_screen);
        assert!(!st.cam_on);
        assert!(!st.cam_before_screen);
        assert!(st.screen_stop.is_none());
    }

    {
        let mut st = mgr.lock().unwrap();
        st.screen_share_pending = true;
    }
    let err = set_screen_share(&host, &mgr, true)
        .await
        .expect_err("must reject when screen_share_pending=true");
    assert!(err.contains("picker"), "unexpected err: {err}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn subscriber_config_matches_zcall_engine_roles() {
    if std::fs::metadata("/tmp/zaly-group-subscribe").is_err() {
        let empty = ZaloCoreConfig::from_map(&BTreeMap::new());
        assert_eq!(subscriber_config_with(&empty, false), Some((false, 0x06)));
        assert_eq!(subscriber_config_with(&empty, true), Some((true, 0x03)));
    }
    let mut map = BTreeMap::new();
    map.insert("ZCALL_GROUP_SUBSCRIBE".into(), "full".into());
    let full = ZaloCoreConfig::from_map(&map);
    assert_eq!(subscriber_config_with(&full, false), Some((true, 0xff)));
    map.insert("ZCALL_GROUP_SUBSCRIBE".into(), "off".into());
    let off = ZaloCoreConfig::from_map(&map);
    assert_eq!(subscriber_config_with(&off, true), None);
}

#[test]
fn publish_layers_uses_single_kbps_layer() {
    let host = zaly_publish_layers(false);
    let callee = zaly_publish_layers(true);
    assert_eq!(host, &[(0, 700, 640, 480)]);
    assert_eq!(callee, &[(0, 700, 640, 480)]);
    assert!(host[0].1 < 10_000, "bitrate must be kbps, not bps");
}

#[test]
fn group_member_uids_sorts_dedups_and_drops_zero() {
    assert_eq!(
        group_member_uids(&[300, 0, 100, 300], 200),
        vec![100, 200, 300]
    );
}

#[test]
fn group_audio_crypto_auto_detects_plain_and_noseq_opus() {
    let key = SrtpKey::from_session_blob("0123456789abcdefghijklmnopqrst").unwrap();
    let plain_opus = vec![0x48, 0x11, 0x22, 0x33, 0x44, 0x55];
    let mut rtp = vec![0x80, 112, 0, 1, 0, 0, 0, 0];
    rtp.extend_from_slice(&100589984u32.to_be_bytes());
    rtp.extend_from_slice(&plain_opus);
    let encrypted_rtp = key.protect_noseq(&rtp, 0).unwrap();
    let encrypted_payload = encrypted_rtp[12..].to_vec();

    let mut crypto_enc = GroupAudioCrypto::new(Some(key.clone()), None);
    let (out1, _) = crypto_enc.resolve(100589984, 112, 0, encrypted_payload.clone());
    assert_eq!(out1, plain_opus);
    let (out2, _) = crypto_enc.resolve(100589984, 112, 0, encrypted_payload);
    assert_eq!(out2, plain_opus);
    assert_eq!(
        crypto_enc.modes.get(&100589984),
        Some(&AudioPeerMode::NoSeqPrimary)
    );

    let mut crypto_plain = GroupAudioCrypto::new(Some(key.clone()), None);
    let (p1, mode1) = crypto_plain.resolve(2002, 112, 0, plain_opus.clone());
    let (p2, mode2) = crypto_plain.resolve(2002, 112, 0, plain_opus.clone());
    assert!(
        p1.is_empty(),
        "unencrypted opus must be dropped when SRTP key is set"
    );
    assert!(
        p2.is_empty(),
        "unencrypted opus must be dropped when SRTP key is set"
    );
    assert_ne!(mode1, "detect_plain");
    assert_ne!(mode2, "plain");
    assert_ne!(crypto_plain.modes.get(&2002), Some(&AudioPeerMode::Plain));

    let mut crypto_unencrypted = GroupAudioCrypto::new(None, None);
    let (u1, u_mode) = crypto_unencrypted.resolve(2003, 112, 0, plain_opus.clone());
    assert_eq!(u1, plain_opus);
    assert_eq!(u_mode, "plain");
    assert_eq!(
        crypto_unencrypted.modes.get(&2003),
        Some(&AudioPeerMode::Plain)
    );

    let colliding_ssrc = (1u32..20_000)
        .find(|&ssrc| {
            let mut probe = vec![0x80, 112, 0, 1, 0, 0, 0, 0];
            probe.extend_from_slice(&ssrc.to_be_bytes());
            probe.extend_from_slice(&plain_opus);
            key.protect_noseq(&probe, 0)
                .ok()
                .is_some_and(|enc| is_plausible_voip_opus(&enc[12..]))
        })
        .expect("must find SSRC whose ciphertext collides with a valid Opus TOC");
    let mut rtp_col = vec![0x80, 112, 0, 1, 0, 0, 0, 0];
    rtp_col.extend_from_slice(&colliding_ssrc.to_be_bytes());
    rtp_col.extend_from_slice(&plain_opus);
    let col_payload = key.protect_noseq(&rtp_col, 0).unwrap()[12..].to_vec();
    assert!(is_plausible_voip_opus(&col_payload));
    let mut crypto_col = GroupAudioCrypto::new(Some(key), None);
    let (c1, _) = crypto_col.resolve(colliding_ssrc, 112, 0, col_payload.clone());
    let (c2, _) = crypto_col.resolve(colliding_ssrc, 112, 0, col_payload);
    assert_eq!(c1, plain_opus);
    assert_eq!(c2, plain_opus);
    assert_eq!(
        crypto_col.modes.get(&colliding_ssrc),
        Some(&AudioPeerMode::NoSeqPrimary)
    );
}

#[test]
fn record_group_call_badge_emits_typed_group_message_with_cli_msg_id() {
    struct CapturingHost {
        dir: PathBuf,
        events: Mutex<Vec<DomainEvent>>,
    }
    impl RtcHost for CapturingHost {
        fn data_dir(&self) -> &Path {
            &self.dir
        }
        fn session_snapshot(&self) -> Result<SessionSnapshot, String> {
            Err("no session".into())
        }
        fn get_setting(&self, _key: &str) -> Option<String> {
            None
        }
        fn set_setting(&self, _key: &str, _value: &str) {}
        fn emit_event(&self, event: DomainEvent) {
            self.events.lock().unwrap().push(event);
        }
        fn record_group_call_log(&self, _msg: &CallHistoryMsg) -> bool {
            true
        }
        fn is_one_to_one_active(&self) -> bool {
            false
        }
        fn is_group_active(&self) -> bool {
            false
        }
    }

    let host = CapturingHost {
        dir: PathBuf::from("/tmp"),
        events: Mutex::new(Vec::new()),
    };
    let ring = GroupRing::new_outgoing(
        777000111,
        "424242424".to_string(),
        "Dev Team".to_string(),
        String::new(),
        2002,
        true,
        Vec::new(),
    );
    record_group_call_badge(&host, &ring, 45, "me");
    let events = host.events.lock().unwrap();
    assert_eq!(events.len(), 1);
    match &events[0] {
        DomainEvent::MessageReceived {
            thread_id,
            from_me,
            cli_msg_id,
            msg_type,
            is_group,
            is_hidden,
            is_muted,
            is_replay,
            ..
        } => {
            assert_eq!(thread_id, "424242424");
            assert!(*from_me);
            assert_eq!(cli_msg_id, "grpcall-777000111");
            assert_eq!(msg_type, "chat.recommended");
            assert!(*is_group);
            assert!(!*is_hidden);
            assert!(!*is_muted);
            assert!(!*is_replay);
        }
        other => panic!("expected MessageReceived, got {other:?}"),
    }
}

#[test]
fn group_audio_crypto_bounds_ssrc_modes_and_handshake_rejects_empty_session() {
    let key = SrtpKey::from_session_blob("0123456789abcdefghijklmnopqrst").unwrap();
    let mut crypto = GroupAudioCrypto::new(Some(key), None);
    for ssrc in 1..=100u32 {
        let _ = crypto.resolve(ssrc, 112, 0, vec![0x48, 0x01, 0x02]);
    }
    assert_eq!(
        crypto.modes.len(),
        crate::group::audio_crypto::MAX_AUDIO_CRYPTO_PEERS
    );

    let mut relay = zalo_protocol::voip::relay::RelayClient::bind().unwrap();
    let relays = ["198.51.100.1:4200".parse().unwrap()];
    let err = crate::group::audio_crypto::handshake_group_relay(
        &mut relay, &relays, "", 12345, 1001, 1001, false,
    )
    .expect_err("empty session must be rejected");
    assert!(err.contains("session"));
}

#[test]
fn group_call_stats_bounds_ssrcs_and_records_overflow() {
    let stats = crate::group::stats::GroupCallStats::new();
    for ssrc in 1..=80u32 {
        stats.record_ssrc(ssrc);
    }
    assert_eq!(stats.ssrcs_snapshot().len(), 64);
    assert_eq!(stats.ssrc_overflow.load(Ordering::Relaxed), 16);
    stats.reset();
    assert_eq!(stats.ssrcs_snapshot().len(), 0);
    assert_eq!(stats.ssrc_overflow.load(Ordering::Relaxed), 0);
}

#[test]
fn group_relay_ip_validation_rejects_non_global_endpoints() {
    use crate::config::is_valid_relay_addr;
    for bad in [
        "127.0.0.1:4200",
        "10.0.0.5:4200",
        "172.16.1.1:4200",
        "192.168.1.1:4200",
        "169.254.169.254:4200",
        "100.64.0.1:4200",
        "224.0.0.1:4200",
        "0.0.0.0:4200",
        "8.8.8.8:0",
        "[::1]:4200",
        "[fe80::1]:4200",
        "[fc00::1]:4200",
        "[::ffff:127.0.0.1]:4200",
    ] {
        let addr: std::net::SocketAddr = bad.parse().unwrap();
        assert!(!is_valid_relay_addr(&addr), "must reject {bad}");
    }
    let good: std::net::SocketAddr = "171.244.25.87:4200".parse().unwrap();
    assert!(is_valid_relay_addr(&good));
}

#[test]
fn group_controls_harden_answered_elsewhere_end_and_ring_refresh() {
    let dir = std::env::temp_dir().join(format!("zalo-rtc-grp-ctrl-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let host = TestHost { dir: dir.clone() };
    let mgr = GroupManager::default();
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

    // Incoming voice-only group ring.
    let req_voice_data = json!({
        "id": "555111222",
        "groupId": "424242424",
        "hostCall": 1001,
        "receiverId": 2002,
        "callType": 0,
        "callSetting": {"servers": [{"rtpaddr": "171.244.25.87:4200"}], "session": "S".repeat(32)}
    });
    crate::group::controls::handle_ws_event(
        &host,
        &mgr,
        &wrap("group_request", req_voice_data.clone()),
    );
    assert!(!mgr.snapshot().unwrap().video);

    // Same-call_id refresh attempting silent video upgrade must not flip video=true.
    let req_upgrade = wrap(
        "group_request",
        json!({
            "id": "555111222",
            "groupId": "424242424",
            "hostCall": 1001,
            "receiverId": 2002,
            "callType": 1,
            "callSetting": {"servers": [{"rtpaddr": "127.0.0.1:4200"}], "session": "X".repeat(32)}
        }),
    );
    crate::group::controls::handle_ws_event(&host, &mgr, &req_upgrade);
    assert!(!mgr.snapshot().unwrap().video);

    // group_answer with empty id must NOT dismiss incoming ring.
    let ans_empty = wrap("group_answer", json!({"fromId": 2002}));
    crate::group::controls::handle_ws_event(&host, &mgr, &ans_empty);
    assert!(mgr.active());

    // group_answer with matching callId and fromId == receiver dismisses incoming ring.
    let ans_ok = wrap(
        "group_answer",
        json!({"callId": "555111222", "fromId": 2002}),
    );
    crate::group::controls::handle_ws_event(&host, &mgr, &ans_ok);
    assert!(!mgr.active());

    // clear_pending_for_gen must ignore mismatched generation and bump generation on match.
    {
        let mut st = mgr.lock().unwrap();
        st.ring = GroupRing::from_event(&req_voice_data);
        st.phase = "connecting".into();
        st.generation = mgr.next_gen();
    }
    let gen_now = mgr.current_gen();
    crate::group::http_helpers::clear_pending_for_gen(&host, &mgr, gen_now + 99, "stale");
    assert!(mgr.active());
    crate::group::http_helpers::clear_pending_for_gen(&host, &mgr, gen_now, "failed");
    assert!(!mgr.active());
    assert_ne!(mgr.current_gen(), gen_now);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn group_rejoin_voice_uses_call_type_zero() {
    // Rejoin payload for voice-only call must encode callType=0 (not 1, which maps to video=true).
    let synthetic_voice = json!({
        "id": "999888777",
        "groupId": "424242424",
        "hostCall": "1001",
        "receiverId": "2002",
        "callType": 0,
    });
    let ring = GroupRing::from_event(&synthetic_voice).unwrap();
    assert!(!ring.video);
    assert_eq!(ring.call_type, 0);
}

#[tokio::test]
async fn group_set_noise_suppression_and_video_effects_update_state_cleanly() {
    use zalo_domain::model::call::{VideoEffectsConfig, VideoFilter, VirtualBgMode};

    let dir = std::env::temp_dir().join(format!("zalo-rtc-grp-fx-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let host: Arc<dyn crate::host::RtcHost> = Arc::new(TestHost { dir: dir.clone() });
    let mgr = Arc::new(GroupManager::default());

    assert!(!crate::group::set_noise_suppression(&mgr, false));
    let fx = VideoEffectsConfig {
        mirror: false,
        filter: VideoFilter::Crisp,
        virtual_bg: VirtualBgMode::None,
        custom_bg_path: None,
    };
    crate::group::set_video_effects(&host, &mgr, fx.clone())
        .await
        .expect("set_video_effects when idle");
    assert_eq!(*mgr.video_effects.lock().unwrap(), fx);
    assert_eq!(
        host.selfie_seg_model_path(),
        dir.join("models").join("selfie_seg_v1").join("model.onnx")
    );
    assert!(host.noise_suppression_enabled());

    // Toggling video effects or restarting camera while screen sharing must NOT stop screen share.
    let screen_stop = Arc::new(AtomicBool::new(false));
    {
        let mut st = mgr.lock().unwrap();
        st.phase = "calling".into();
        st.ring = GroupRing::from_event(&json!({
            "id": "888777666",
            "groupId": "424242424",
            "hostCall": "1001",
            "receiverId": "1001",
            "callType": 1,
        }));
        st.cam_on = true;
        st.sharing_screen = true;
        st.screen_stop = Some(screen_stop.clone());
        st.cam_capture_started = false;
    }

    let fx_none = VideoEffectsConfig {
        mirror: false,
        filter: VideoFilter::Natural,
        virtual_bg: VirtualBgMode::None,
        custom_bg_path: None,
    };
    crate::group::set_video_effects(&host, &mgr, fx_none.clone())
        .await
        .expect("set_video_effects during screen share");
    crate::group::restart_camera_if_on(&host, &mgr)
        .await
        .expect("restart_camera_if_on during screen share");

    {
        let st = mgr.lock().unwrap();
        assert!(st.sharing_screen, "screen sharing must remain active");
        assert!(
            !screen_stop.load(Ordering::Relaxed),
            "screen_stop must not be signaled"
        );
        assert!(
            st.screen_stop.is_some(),
            "screen_stop handle must remain intact"
        );
        assert!(
            !st.cam_capture_started,
            "camera capture must not start while sharing screen"
        );
    }
    assert_eq!(*mgr.video_effects.lock().unwrap(), fx_none);

    let _ = std::fs::remove_dir_all(&dir);
}

struct EventCaptureHost {
    dir: PathBuf,
    cam_override: String,
    events: Mutex<Vec<DomainEvent>>,
}

impl RtcHost for EventCaptureHost {
    fn data_dir(&self) -> &Path {
        &self.dir
    }
    fn session_snapshot(&self) -> Result<SessionSnapshot, String> {
        Err("no session".into())
    }
    fn get_setting(&self, _key: &str) -> Option<String> {
        None
    }
    fn set_setting(&self, _key: &str, _value: &str) {}
    fn emit_event(&self, event: DomainEvent) {
        if let Ok(mut g) = self.events.lock() {
            g.push(event);
        }
    }
    fn record_group_call_log(&self, _msg: &CallHistoryMsg) -> bool {
        false
    }
    fn is_one_to_one_active(&self) -> bool {
        false
    }
    fn is_group_active(&self) -> bool {
        false
    }
    fn core_config(&self) -> ZaloCoreConfig {
        let mut map = BTreeMap::new();
        map.insert("ZALY_CAMERA".to_string(), self.cam_override.clone());
        ZaloCoreConfig::from_map(&map)
    }
}

#[test]
fn clear_pending_for_gen_emits_terminal_ended_events_for_ringtone_stop() {
    let dir = std::env::temp_dir().join(format!("zalo-rtc-grp-term-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let host = Arc::new(EventCaptureHost {
        dir: dir.clone(),
        cam_override: String::new(),
        events: Mutex::new(Vec::new()),
    });
    let mgr = Arc::new(GroupManager::default());
    let ring = GroupRing::from_event(&json!({
        "id": "777666555",
        "groupId": "424242424",
        "hostCall": "1001",
        "receiverId": "2002",
        "callType": 0,
    }))
    .unwrap();
    let gen_now = {
        let mut st = mgr.lock().unwrap();
        st.ring = Some(ring);
        st.phase = "connecting".into();
        st.generation = mgr.next_gen();
        st.generation
    };

    crate::group::http_helpers::clear_pending_for_gen(host.as_ref(), &mgr, gen_now, "join failed");

    assert!(!mgr.active());
    let events = host.events.lock().unwrap();
    assert!(events.iter().any(|ev| matches!(
        ev,
        DomainEvent::GroupCallState(snap)
            if snap.state == GroupCallState::Ended
                && snap.call_id == "777666555"
                && snap.error == "join failed"
    )));
    assert!(events.iter().any(|ev| matches!(
        ev,
        DomainEvent::GroupCallEnded { call_id, .. } if call_id == "777666555"
    )));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn group_camera_busy_emits_call_camera_error_and_resets_cam_on() {
    use zalo_domain::model::call::VideoEffectsConfig;

    use crate::group::manager::make_group_camera_error_cb;
    use crate::one_to_one::video_pipeline::{
        CaptureToPreviewParams, start_capture_to_with_preview,
    };

    let dir = std::env::temp_dir().join(format!("zalo-rtc-grp-cambusy-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let host: Arc<EventCaptureHost> = Arc::new(EventCaptureHost {
        dir: dir.clone(),
        cam_override: "/nonexistent/zaly_busy_camera_grp".into(),
        events: Mutex::new(Vec::new()),
    });
    let host_dyn: Arc<dyn RtcHost> = host.clone();
    let mgr = Arc::new(GroupManager::default());
    let call_stop = Arc::new(AtomicBool::new(false));
    let cam_stop = Arc::new(AtomicBool::new(false));
    let sink = {
        let mut st = mgr.lock().unwrap();
        st.phase = "calling".into();
        st.ring = GroupRing::from_event(&json!({
            "id": "555444333",
            "groupId": "424242424",
            "hostCall": "1001",
            "receiverId": "1001",
            "callType": 1,
        }));
        st.cam_on = true;
        st.cam_capture_started = true;
        st.call_stop = Some(call_stop.clone());
        st.cam_stop = Some(cam_stop.clone());
        st.video_sink.clone()
    };
    mgr.frames.store_rgb("grp-local", 2, 2, vec![64; 12]);
    assert!(mgr.snapshot().unwrap().cam_on);

    let on_cam_err =
        make_group_camera_error_cb(&host_dyn, &mgr, "555444333".into(), cam_stop.clone(), None);
    start_capture_to_with_preview(CaptureToPreviewParams {
        host: host_dyn,
        frames: mgr.frames.clone(),
        call_id: "555444333".into(),
        sink,
        stop: call_stop.clone(),
        cam_stop,
        fps: 20,
        effects: Arc::new(Mutex::new(VideoEffectsConfig::default())),
        on_camera_error: Some(on_cam_err),
    });

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let has_err = host.events.lock().unwrap().iter().any(|ev| {
            matches!(
                ev,
                DomainEvent::CallCameraError {
                    call_id: Some(cid),
                    ..
                } if cid == "555444333"
            )
        });
        if has_err {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for group CallCameraError"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    call_stop.store(true, Ordering::Relaxed);

    assert!(
        !mgr.snapshot().unwrap().cam_on,
        "GroupManager cam_on must reset to false so subsequent snapshots stay false"
    );
    assert!(
        mgr.frames.get("grp-local").is_none(),
        "group local preview must be cleared on camera error"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
