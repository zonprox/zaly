//! Migrated group call ring/roster unit tests from `group_call.rs`.

use serde_json::{Value, json};
use zalo_domain::i18n::Lang;

use crate::group::media_info::{GroupMember, id_value};
use crate::group::ring::GroupRing;
use crate::group::roster::{ACTIVE_MEDIA_CALL_STATE, GroupCall, IN_ROOM_CALL_STATE};

fn sample() -> Value {
    json!({
        "act_type": "voip",
        "act": "group_request",
        "data": {
            "id": "777000111",
            "groupId": "424242424",
            "groupName": "Nhóm thử",
            "groupAvatar": "https://example.invalid/g.jpg",
            "hostCall": 1001,
            "fromId": "1001",
            "receiverId": "2002",
            "callType": 1,
            "maxUsers": 8,
            "partnerInfo": [
                {"userId": 1001, "name": "Chủ phòng", "avatar": "https://example.invalid/a.jpg", "callState": 1},
                {"userId": 3003, "name": "Bạn B"},
                {"userId": 2002, "name": "Tôi"}
            ],
            "callSetting": {"servers": [{"rtpaddr": "203.0.113.7|4200"}], "session": "x"}
        }
    })
}

#[test]
fn parses_group_request() {
    let r = GroupRing::from_event(&sample()).expect("ring");
    assert_eq!(r.call_id, "777000111");
    assert_eq!(r.group_id, "424242424");
    assert_eq!(r.name, "Nhóm thử");
    assert_eq!(r.avatar, "https://example.invalid/g.jpg");
    assert_eq!(r.members, 3);
    assert_eq!(r.host_name, "Chủ phòng");
    assert!(r.video);
    assert_eq!(
        r.subtitle(Lang::Vi),
        "Chủ phòng đang gọi nhóm video · 3 người"
    );
    assert_eq!(
        r.subtitle(Lang::En),
        "Chủ phòng is starting a group call (video) · 3 participants"
    );
}

#[test]
fn video_type_and_fallbacks() {
    let mut ev = sample();
    ev["data"]["callType"] = json!(6);
    ev["data"]["groupName"] = json!("");
    ev["data"]["Dname"] = json!("Tên dự phòng");
    ev["data"]["partnerInfo"] = json!([]);
    let r = GroupRing::from_event(&ev).unwrap();
    assert!(r.video);
    assert_eq!(r.name, "Tên dự phòng");
    assert_eq!(r.subtitle(Lang::Vi), "Tên dự phòng đang gọi nhóm video");
    assert_eq!(
        r.subtitle(Lang::En),
        "Tên dự phòng is starting a group call (video)"
    );
    assert!(GroupRing::from_event(&json!({"data": {"groupName": "x"}})).is_none());

    let mut fallback_ev = json!({
        "data": {
            "id": "888",
            "groupId": "999",
            "callType": 0
        }
    });
    let r_en = GroupRing::from_event_with_lang(&fallback_ev, Lang::En).unwrap();
    assert_eq!(r_en.name, "Group call");
    assert_eq!(
        r_en.subtitle(Lang::En),
        "Someone is starting a group call (voice)"
    );
    fallback_ev["data"]["callType"] = json!(1);
    let r_vi = GroupRing::from_event_with_lang(&fallback_ev, Lang::Vi).unwrap();
    assert_eq!(r_vi.name, "Cuộc gọi nhóm");
    assert_eq!(r_vi.subtitle(Lang::Vi), "Có người đang gọi nhóm video");
}

#[test]
fn builds_group_signal_payloads_with_zalo_field_names() {
    let r = GroupRing::from_event(&sample()).unwrap();
    let ans = r.answer_payload();
    for k in [
        "calleeId", "callId", "callType", "hostCall", "data", "partners",
    ] {
        assert!(ans.get(k).is_some(), "answer missing `{k}`");
    }
    assert_eq!(ans["callId"], 777000111u64);
    assert_eq!(ans["hostCall"], 1001u64);
    assert_eq!(ans["calleeId"], 1001u64);
    assert_eq!(ans["callType"], 1u64);
    assert_eq!(ans["partners"], json!([1001u64, 3003u64, 2002u64]));

    let join = r.join_payload();
    for k in [
        "userId",
        "callId",
        "hostCall",
        "status",
        "srcJoinCall",
        "audioState",
        "videoState",
        "data",
    ] {
        assert!(join.get(k).is_some(), "join missing `{k}`");
    }
    assert_eq!(join["userId"], 2002u64);

    let ping = r.ping_payload();
    for k in [
        "callId",
        "hostCall",
        "userId",
        "callState",
        "audioState",
        "videoState",
        "params",
    ] {
        assert!(ping.get(k).is_some(), "ping missing `{k}`");
    }
    let st = r.state_payload();
    assert_eq!(st.as_object().unwrap().len(), 3);

    let ops: Vec<u32> = r.probe_steps().iter().map(|(o, _)| *o).collect();
    assert_eq!(ops, vec![12436, 12043, 12445, 12097, 12097, 12438]);
    assert_eq!(id_value("abc"), json!("abc"));
}

#[test]
fn own_states_come_from_partner_info() {
    let mut ev = sample();
    ev["data"]["partnerInfo"][2] =
        json!({"userId": 2002, "name": "Tôi", "audioState": 0, "videoState": 1, "callState": 3});
    let r = GroupRing::from_event(&ev).unwrap();
    assert_eq!(
        (r.my_call_state, r.my_audio_state, r.my_video_state),
        (Some(3), Some(0), Some(1))
    );
    let join = r.join_payload();
    assert_eq!(
        (join["audioState"].as_u64(), join["videoState"].as_u64()),
        (Some(0), Some(1))
    );
}

#[test]
fn finish_payload_uses_zalo_field_names_and_own_join_time() {
    let mut ev = sample();
    ev["data"]["partnerInfo"][2] =
        json!({"userId": 2002, "name": "Tôi", "timeJoinCall": 1793545771u64, "callState": 2});
    let ring = GroupRing::from_event(&ev).unwrap();
    let call = GroupCall::new(ring, 1_000);
    let f = call.finish_payload(65);
    for k in [
        "callId", "callType", "data", "duration", "hostCall", "partners", "status", "joinTime",
    ] {
        assert!(f.get(k).is_some(), "finish missing `{k}`");
    }
    assert_eq!(f["callId"], 777000111u64);
    assert_eq!(f["duration"], 65u64);
    assert_eq!(f["status"], 50u64);
    assert_eq!(f["joinTime"], 1793545771u64);
    assert!(f["data"].is_string());
    assert_eq!(call.finish_payload(0)["status"], 103u64);

    let call2 = GroupCall::new(GroupRing::from_event(&sample()).unwrap(), 4242);
    assert_eq!(call2.finish_payload(1)["joinTime"], 4242u64);
    assert_eq!(call.ring.ping_payload()["callState"], IN_ROOM_CALL_STATE);
}

#[test]
fn interval_accepts_seconds_or_millis_and_clamps() {
    let mut ev = sample();
    assert_eq!(GroupRing::from_event(&ev).unwrap().ping_interval_secs, 10);
    ev["data"]["interval"] = json!(5);
    assert_eq!(GroupRing::from_event(&ev).unwrap().ping_interval_secs, 5);
    ev["data"]["interval"] = json!(7000);
    assert_eq!(GroupRing::from_event(&ev).unwrap().ping_interval_secs, 7);
    ev["data"]["interval"] = json!("1");
    assert_eq!(GroupRing::from_event(&ev).unwrap().ping_interval_secs, 3);
    ev["data"]["interval"] = json!(600_000);
    assert_eq!(GroupRing::from_event(&ev).unwrap().ping_interval_secs, 30);
}

#[test]
fn ping_response_updates_roster_keeping_names_and_counts_failures() {
    let ring = GroupRing::from_event(&sample()).unwrap();
    let mut call = GroupCall::new(ring, 1);
    assert_eq!(call.members.len(), 3);
    let resp = json!({"data": json!({
        "callId": 777000111u64, "num_members": 3, "error": 0, "message": "ok",
        "partnerInfo": [
            {"userId": 1001, "audioState": 0, "videoState": 1, "callState": 2},
            {"userId": 4004, "audioState": 1, "videoState": 0, "callState": 1}
        ]
    }).to_string(), "message": null});
    assert!(call.apply_ping(&resp));
    assert_eq!(call.members.len(), 4);
    let host = call.members.iter().find(|m| m.id == "1001").unwrap();
    assert_eq!(host.name, "Chủ phòng");
    assert_eq!(
        (host.audio, host.video, host.call_state),
        (Some(0), Some(1), Some(2))
    );
    assert!(!host.to_domain_member(false).muted);
    let peer4 = call.members.iter().find(|m| m.id == "4004").unwrap();
    assert!(peer4.to_domain_member(false).muted);
    assert_eq!(call.ping_failures, 0);
    assert!(!call.apply_ping(&resp));

    assert!(!call.apply_ping(&json!({"__error": {"error_code": -121}})));
    assert!(!call.apply_ping(&json!({"data": json!({"error": 5}).to_string()})));
    assert_eq!(call.ping_failures, 2);
    call.apply_ping(&resp);
    assert_eq!(call.ping_failures, 0);
}

#[test]
fn broadcast_updates_one_member_and_end_events_match_call_id() {
    let ring = GroupRing::from_event(&sample()).unwrap();
    let mut call = GroupCall::new(ring, 1);
    let ev = json!({"act":"group_broadcast","data":{"callId":777000111u64,"userId":3003,"audioState":0,"videoState":0,"callState":2,"hostCall":1001}});
    assert!(call.apply_broadcast(&ev));
    let b = call.members.iter().find(|m| m.id == "3003").unwrap();
    assert_eq!(b.audio, Some(0));
    assert_eq!(b.name, "Bạn B");
    let other = json!({"data":{"callId":1u64,"userId":3003,"audioState":1}});
    assert!(!call.apply_broadcast(&other));
    assert!(call.is_ended_by(&json!({"data":{"id":"777000111"}})));
    assert!(!call.is_ended_by(&json!({"data":{"id":"5"}})));
    assert_eq!(call.domain_members().len(), 3);
    assert_eq!(
        call.ring
            .setup_steps()
            .iter()
            .map(|(o, _)| *o)
            .collect::<Vec<_>>(),
        vec![12436]
    );
}

#[test]
fn request_call_payload_matches_native_12434_shape() {
    let mut ev = sample();
    ev["data"]["callType"] = json!(6);
    let mut ring = GroupRing::from_event(&ev).unwrap();
    ring.group_noise_id = "133774465141478737".to_string();
    ring.max_users = 8;
    let long = "1000000000000000001".to_string();

    let p12433 =
        ring.requestcall_payload_long(1, "133774465141478737", std::slice::from_ref(&long));
    assert_eq!(p12433["groupId"], "133774465141478737");
    assert_eq!(p12433["typeRequest"], 1);
    assert_eq!(
        p12433["partners"],
        json!(format!("{}\n", r#"["1000000000000000001"]"#))
    );
    let d12433_raw = p12433["data"].as_str().expect("12433 data jsonCpp string");
    assert!(d12433_raw.ends_with('\n'));
    let d12433: Value = serde_json::from_str(d12433_raw).unwrap();
    assert_eq!(d12433["groupId"], "133774465141478737");
    assert_eq!(d12433["groupName"], "Nhóm thử");
    assert_eq!(d12433["maxUsers"], 8u64);
    assert_eq!(
        d12433["noiseId"],
        json!(format!("{}\n", r#"["1000000000000000001"]"#))
    );

    let p = ring.request_call_payload(std::slice::from_ref(&long), "sess");
    assert!(p.get("calleeId").is_none());
    for k in [
        "callId", "callType", "data", "session", "partners", "groupId",
    ] {
        assert!(p.get(k).is_some(), "12434 missing `{k}`");
    }
    assert_eq!(p["callType"], 1);
    assert_eq!(
        p["partners"],
        json!(format!("{}\n", r#"["1000000000000000001"]"#))
    );
    assert_eq!(p["groupId"], "133774465141478737");
    let data_raw = p["data"].as_str().unwrap();
    assert!(data_raw.ends_with('\n'));
    let data: Value = serde_json::from_str(data_raw).unwrap();
    assert_eq!(data["codec"], "");
    for k in [
        "codec",
        "extendData",
        "rtpAddress",
        "rtcpAddress",
        "rtpAddressIPv6",
        "rtcpAddressIPv6",
        "data",
    ] {
        assert!(data.get(k).is_some(), "data 12434 missing `{k}`");
    }
    let inner_raw = data["data"].as_str().unwrap();
    assert!(inner_raw.ends_with('\n'));
    let inner: Value = serde_json::from_str(inner_raw).unwrap();
    assert_eq!(inner["noiseId"], json!(["1000000000000000001"]));
    assert_eq!(inner["maxUsers"], 8u64);
    assert_eq!(inner["groupName"], "Nhóm thử");
    assert_eq!(inner["hostCall"], 1001u64);
    assert_eq!(data["rtpAddress"], "203.0.113.7|4200");

    ev["data"]["callType"] = json!(5);
    let r2 = GroupRing::from_event(&ev).unwrap();
    assert_eq!(
        r2.request_call_payload(std::slice::from_ref(&long), "s")["callType"],
        0
    );
}

#[test]
fn absorb_nested_12433_params_and_ipv6_fields() {
    let mut ring = GroupRing::new_outgoing(
        1_234_567_890,
        "133774465141478737".to_string(),
        "Dép lào".to_string(),
        String::new(),
        0,
        true,
        vec![GroupMember {
            id: "1199030532497728607".to_string(),
            name: "Minh Anh".to_string(),
            avatar: String::new(),
            call_state: Some(1),
            audio: Some(1),
            video: Some(0),
            join_time: None,
        }],
    );
    let resp = json!({
        "error_code": 0,
        "data": {
            "params": json!({
                "callId": 1234567890u64,
                "groupId": 718482615u64,
                "hostCall": 466795960u64,
                "maxUsers": 8u64,
                "toId": [100589984u64],
                "noise": ["1199030532497728607"],
                "callSetting": {
                    "session": "ABCDEF0123456789ABCDEF0123456789",
                    "servers": [{
                        "rtpaddr": "171.244.25.87:4200",
                        "rtcpaddr": "171.244.25.87:4201",
                        "rtpIPv6": "2405:4800::1:4200",
                        "rtcpIPv6": "2405:4800::1:4201"
                    }],
                    "zrtcConfig": {"srtpKey": "012345678901234567890123456789"}
                }
            }).to_string()
        }
    });
    ring.absorb_signal_response(&resp);
    assert_eq!(ring.group_id, "718482615");
    assert_eq!(ring.max_users, 8);
    assert_eq!(ring.media.rtp_addr_raw, "171.244.25.87:4200");
    assert_eq!(ring.media.rtp_addr_v6, "2405:4800::1:4200");
    assert_eq!(ring.media.rtcp_addr_v6, "2405:4800::1:4201");
    assert_eq!(ring.media.srtp_key.len(), 30);
    assert_eq!(
        ring.noise_map,
        vec![("1199030532497728607".to_string(), "100589984".to_string())]
    );
    let cancel = ring.cancel_payload();
    let cancel_data = cancel["data"].as_str().expect("cancel data jsonCpp string");
    assert!(cancel_data.ends_with('\n'));
    let parsed_cancel: Value = serde_json::from_str(cancel_data).unwrap();
    assert_eq!(parsed_cancel["groupId"], 718482615u64);
}

#[test]
fn add_user_payload_matches_12435_capture() {
    let r = GroupRing::from_event(&sample()).unwrap();
    let partners = vec![
        "1000000000000000002".to_string(),
        "1000000000000000001".to_string(),
    ];
    let p = r.add_user_payload("1000000000000000001", &partners, "session-abc");
    for k in [
        "calleeId", "callId", "callType", "hostCall", "data", "session", "partners",
    ] {
        assert!(p.get(k).is_some(), "12435 missing `{k}`");
    }
    assert_eq!(p["calleeId"], "1000000000000000001");
    assert_eq!(p["hostCall"], 1001u64);
    assert_eq!(p["session"], "session-abc");
    assert_eq!(p["partners"][0], "1000000000000000002");
}

#[test]
fn add_user_response_params_noise_merges_roster() {
    let ring = GroupRing::from_event(&sample()).unwrap();
    let mut call = GroupCall::new(ring, 1);
    let resp = json!({
        "status": 0,
        "params": json!({
            "toId": [], "partnerInfo": [], "groupId": 424242424u64,
            "noise": {"1000000000000000003": 4004},
            "failedId": {}, "id": 777000111u64, "fromId": 2002, "status": 1
        }).to_string()
    });
    assert!(call.apply_roster_event(&resp));
    assert!(
        call.ring
            .noise_map
            .iter()
            .any(|(l, s)| l == "1000000000000000003" && s == "4004")
    );
}

#[test]
fn group_add_user_brings_new_member_name_avatar_and_call_state() {
    let ring = GroupRing::from_event(&sample()).unwrap();
    let mut call = GroupCall::new(ring, 1);
    let ev = json!({
        "act": "group_add_user",
        "data": {
            "id": 777000111u64,
            "groupId": 424242424u64,
            "hostCall": 1001,
            "fromId": 1001,
            "toId": [4004],
            "addType": 0,
            "mapNoiseId": {"1000000000000000003": 4004},
            "partnerInfo": [
                {"userId": 4004, "name": "Anh Tú Atus", "avatar": "https://example.invalid/tu.jpg",
                 "callState": 1, "audioState": 0, "videoState": 0, "timeJoinCall": -1, "lastActivate": 5},
                {"userId": 1001, "name": "Chủ phòng", "avatar": "https://example.invalid/a.jpg",
                 "callState": 3, "audioState": 0, "videoState": 0},
                {"userId": 2002, "name": "Tôi", "callState": 3}
            ]
        }
    });
    assert!(call.apply_roster_event(&ev));
    let member = call
        .members
        .iter()
        .find(|m| m.id == "4004")
        .expect("new member");
    assert_eq!(member.name, "Anh Tú Atus");
    assert_eq!(member.avatar, "https://example.invalid/tu.jpg");
    assert_eq!(member.call_state, Some(1));
    assert!(
        call.ring
            .noise_map
            .iter()
            .any(|(l, s)| l == "1000000000000000003" && s == "4004")
    );
    assert!(!call.apply_roster_event(&ev));

    assert!(call.apply_member_answer(&json!({
        "data": {"callId": 777000111u64, "fromId": 4004}
    })));
    assert_eq!(
        call.members
            .iter()
            .find(|m| m.id == "4004")
            .unwrap()
            .call_state,
        Some(3)
    );

    assert!(call.apply_member_left(&json!({"data": {"id": 777000111u64, "fromId": 4004}})));
    assert_eq!(
        call.members
            .iter()
            .find(|m| m.id == "4004")
            .unwrap()
            .call_state,
        Some(0)
    );
    assert!(!call.apply_member_left(&json!({"data": {"id": 777000111u64, "fromId": 1001}})));
}

#[test]
fn cancel_and_answer_matching() {
    let r = GroupRing::from_event(&sample()).unwrap();
    assert!(r.matches_cancel(
        &json!({"act":"group_cancel","data":{"id":"777000111","hostCall":1001,"status":3}})
    ));
    assert!(r.matches_cancel(&json!({"data":{"hostCall":"1001"}})));
    assert!(!r.matches_cancel(&json!({"data":{"id":"999","hostCall":1001}})));
    assert!(r.answered_elsewhere(&json!({"data":{"id":"777000111","fromId":"2002"}})));
    assert!(r.answered_elsewhere(&json!({"data":{"callId":"777000111","fromId":"2002"}})));
    assert!(!r.answered_elsewhere(&json!({"data":{"fromId":"2002"}})));
    assert!(!r.answered_elsewhere(&json!({"data":{"id":"","fromId":"2002"}})));
    assert!(!r.answered_elsewhere(&json!({"data":{"id":"777000111","fromId":"3003"}})));
    assert!(!r.answered_elsewhere(&json!({"data":{"id":"other","fromId":"2002"}})));
}

#[test]
fn parses_media_info_broadcast_polarity_and_outgoing_payloads() {
    let mut ev = sample();
    let sess = "A".repeat(154);
    let sk = "K".repeat(30);
    ev["data"]["callSetting"] = json!({
        "servers": [
            {"rtpaddr": "203.0.113.7|4200"},
            {"rtpaddr": "203.0.113.8:4201"}
        ],
        "session": sess,
        "zrtcConfig": {"srtpKey": sk}
    });
    let r = GroupRing::from_event(&ev).unwrap();
    assert!(r.media.has_viable_session());
    assert_eq!(
        r.media.servers,
        vec!["203.0.113.7|4200", "203.0.113.8:4201"]
    );
    assert_eq!(r.media.session.len(), 154);
    assert_eq!(r.media.srtp_key.len(), 30);
    assert_eq!(
        (r.media.call_id_u32, r.media.my_ssrc, r.media.host_ssrc),
        (777000111, 2002, 1001)
    );

    let bc_muted = r.broadcast_payload(ACTIVE_MEDIA_CALL_STATE, true, false);
    assert_eq!(bc_muted["audioState"], 1);
    assert_eq!(bc_muted["videoState"], 1);
    assert_eq!(bc_muted["callState"], ACTIVE_MEDIA_CALL_STATE);
    let bc_unmuted = r.broadcast_payload(ACTIVE_MEDIA_CALL_STATE, false, true);
    assert_eq!(bc_unmuted["audioState"], 0);
    assert_eq!(bc_unmuted["videoState"], 0);

    let mut call = GroupCall::new(r, 100);
    assert!(call.set_self_media_state(true, false, ACTIVE_MEDIA_CALL_STATE));
    let me_ui = call
        .domain_members()
        .into_iter()
        .find(|m| m.me)
        .expect("self member");
    assert!(me_ui.muted);

    let mut out = GroupRing::new_outgoing(
        1_234_567_890,
        "424242424".to_string(),
        "Nhóm Dev".to_string(),
        String::new(),
        2002,
        false,
        vec![GroupMember {
            id: "1001".to_string(),
            name: "Bạn A".to_string(),
            avatar: String::new(),
            call_state: Some(1),
            audio: Some(1),
            video: Some(0),
            join_time: None,
        }],
    );
    let req = out.requestcall_payload(1);
    assert_eq!(req["groupId"], 424242424u64);
    assert_eq!(req["callId"], 1_234_567_890u64);
    assert_eq!(req["partners"], json!([1001u64]));
    out.absorb_signal_response(&json!({
        "data": {
            "servers": [{"rtpaddr": "127.0.0.1|4200"}],
            "session": "S".repeat(64)
        }
    }));
    assert!(out.media.has_viable_session());
    let inv = out.invite_payload("1001");
    assert_eq!(inv["calleeId"], 1001u64);
    assert_eq!(inv["groupId"], 424242424u64);
    assert_eq!(inv["session"].as_str().unwrap().len(), 64);
}

#[test]
fn new_outgoing_sets_wire_video_state_correctly() {
    let vid = GroupRing::new_outgoing(
        1_234_567_891,
        "559422071561687871".to_string(),
        "Dép lào".to_string(),
        String::new(),
        466795960,
        true,
        Vec::new(),
    );
    assert_eq!(vid.my_video_state, Some(0));
    let me_vid = vid.partners.iter().find(|m| m.id == "466795960").unwrap();
    assert_eq!(me_vid.video, Some(0));
    assert!(me_vid.to_domain_member(true).video);

    let voice = GroupRing::new_outgoing(
        1_234_567_892,
        "559422071561687871".to_string(),
        "Dép lào".to_string(),
        String::new(),
        466795960,
        false,
        Vec::new(),
    );
    assert_eq!(voice.my_video_state, Some(1));
    let me_voice = voice.partners.iter().find(|m| m.id == "466795960").unwrap();
    assert_eq!(me_voice.video, Some(1));
    assert!(!me_voice.to_domain_member(true).video);
}

#[test]
fn ping_keepalive_without_partner_info_never_evicts_active_peers() {
    let ring = GroupRing::from_event(&sample()).unwrap();
    let mut call = GroupCall::new(ring, 1);
    let keepalive = json!({"error_code": 0, "data": {"status": 0}});
    assert!(!call.apply_ping(&keepalive));
    for m in &call.members {
        assert_ne!(m.call_state, Some(4));
    }
    let nested = json!({
        "error_code": 0,
        "data": {
            "params": json!({
                "num_members": 3,
                "error": 0,
                "partnerInfo": [
                    {"userId": 1001, "audioState": 0, "videoState": 0, "callState": 3},
                    {"userId": 2002, "audioState": 0, "videoState": 0, "callState": 3},
                    {"userId": 3003, "audioState": 0, "videoState": 0, "callState": 3}
                ]
            }).to_string()
        }
    });
    assert!(call.apply_ping(&nested));
    let p3 = call.members.iter().find(|m| m.id == "3003").unwrap();
    assert_eq!(p3.call_state, Some(3));
    assert_eq!(p3.video, Some(0));
}

#[test]
fn roster_requires_call_id_enforces_broadcast_sender_and_bounds_size() {
    let ring = GroupRing::from_event(&sample()).unwrap();
    let mut call = GroupCall::new(ring, 1);

    // Missing callId must be rejected across roster handlers.
    assert!(!call.apply_roster_event(&json!({"data":{"toId":[4004]}})));
    assert!(!call.apply_member_answer(&json!({"data":{"fromId":4004}})));
    assert!(!call.apply_broadcast_from(
        &json!({"data":{"userId":3003,"audioState":1}}),
        Some("3003")
    ));

    // Spoofed broadcast where outer sender != payload userId must be rejected.
    assert!(!call.apply_broadcast_from(
        &json!({"data":{"callId":777000111u64,"userId":3003,"audioState":1}}),
        Some("4004")
    ));
    assert!(call.apply_broadcast_from(
        &json!({"data":{"callId":777000111u64,"userId":3003,"audioState":1}}),
        Some("3003")
    ));

    // Roster growth is capped at MAX_GROUP_ROSTER_MEMBERS (64).
    let flood: Vec<GroupMember> = (10_000..10_120u32)
        .map(|id| GroupMember {
            id: id.to_string(),
            name: String::new(),
            avatar: String::new(),
            call_state: Some(1),
            audio: Some(0),
            video: Some(1),
            join_time: None,
        })
        .collect();
    assert!(call.merge(&flood));
    assert_eq!(
        call.members.len(),
        crate::group::roster::MAX_GROUP_ROSTER_MEMBERS
    );

    // Deeply nested stringified callSetting must not overflow stack in absorb_from.
    let mut nested = json!({"rtpaddr": "171.244.25.87:4200"});
    for _ in 0..12 {
        nested = json!({"callSetting": nested.to_string()});
    }
    let mut info = crate::group::media_info::GroupMediaInfo::default();
    info.absorb_from(&nested);
}
