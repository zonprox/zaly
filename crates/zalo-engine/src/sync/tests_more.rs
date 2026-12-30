//! Additional sync unit tests (multi-chunk pipeline, byte caps, mentions, partitions) + live sync probes.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::mpsc;
use zalo_domain::events::DomainEvent;
use zalo_domain::paths::default_data_dir;
use zalo_protocol::sync::{self as core_sync, proto, proto::Conversation};

use super::decrypt::{
    MessageRequestSpec, build_capped_message_request, build_queries, build_queries_with_watermarks,
    cap_recent_conversations, normalize_partition,
};
use super::manager::{
    FIRST_CHUNK_CONVS, FIRST_CHUNK_PRIORITY, MAX_OPEN_MESSAGE_SIDS, MAX_SYNC_CONVS,
    MAX_SYNC_REQ_BYTES, new_keypair, progress_detail, status,
};
use super::persist::{
    message_content, msg_type_name, prepare_partition_batch, resolve_conversation,
};
use super::pipeline::maybe_finish_round;
use super::tests::{gmap, make_conv, sync_ctx};
use super::ws_protocol::{cancel, start};
use crate::context::EngineContext;
use crate::session::SessionService;
use crate::social::resolve::resolve_unknown_senders;

#[test]
fn build_capped_message_request_enforces_hard_ws_byte_limit() {
    let convs: Vec<Conversation> = (1..=40)
        .map(|i| {
            make_conv(
                &format!("oneone/26TNDJ1ISF3GGC0TDTE7B45Q9QNNP{i:03}"),
                1,
                1_700_000_000_000 + i,
            )
        })
        .collect();
    let ek = vec![0x11u8; 33];
    let ik = vec![0x22u8; 33];

    let q25 = build_queries(&convs, &HashMap::new(), &HashSet::new(), FIRST_CHUNK_CONVS);
    assert_eq!(q25.len(), FIRST_CHUNK_CONVS);
    let (kept25, body25) = build_capped_message_request(MessageRequestSpec {
        sync_id: "0123456789abcdef0123456789abcdef",
        ek_pub: &ek,
        ik_pub: &ik,
        device: "my-linux-workstation",
        priority: FIRST_CHUNK_PRIORITY,
        queries: q25,
        ussidx: 1,
        req_id: "req_sync_msg_0",
        sync_type: 0,
        temp_key: "short_temp_key_abc",
        max_bytes: MAX_SYNC_REQ_BYTES,
    });
    assert_eq!(kept25.len(), FIRST_CHUNK_CONVS);
    assert!(body25.len() <= MAX_SYNC_REQ_BYTES);

    let q40 = build_queries(&convs, &HashMap::new(), &HashSet::new(), 40);
    assert_eq!(q40.len(), 40);
    let huge_temp_key = "K".repeat(800);
    let (kept40, body40) = build_capped_message_request(MessageRequestSpec {
        sync_id: "0123456789abcdef0123456789abcdef",
        ek_pub: &ek,
        ik_pub: &ik,
        device: &"long-hostname-".repeat(10),
        priority: FIRST_CHUNK_PRIORITY,
        queries: q40,
        ussidx: 2,
        req_id: "req_sync_msg_1",
        sync_type: 1,
        temp_key: &huge_temp_key,
        max_bytes: MAX_SYNC_REQ_BYTES,
    });
    assert!(!kept40.is_empty());
    assert!(kept40.len() < 40);
    assert!(body40.len() <= MAX_SYNC_REQ_BYTES);
}

#[test]
fn cap_recent_conversations_limits_to_max_sync_convs_most_recent() {
    let mut convs: Vec<Conversation> = (1..=320)
        .map(|i| make_conv(&format!("oneone/u{i:03}"), 1, i as u64 * 1000))
        .collect();
    convs.push(make_conv("oneone/dead", 1, 0));
    convs.push(make_conv("0", 1, 9_999_999));

    let mut full_convs = convs.clone();
    cap_recent_conversations(&mut convs, MAX_SYNC_CONVS, false);
    assert_eq!(convs.len(), MAX_SYNC_CONVS);
    assert_eq!(convs.first().unwrap().conv_id, "oneone/u320");
    assert_eq!(convs.last().unwrap().conv_id, "oneone/u071");

    cap_recent_conversations(&mut full_convs, MAX_SYNC_CONVS, true);
    assert_eq!(full_convs.len(), 320);
    assert_eq!(full_convs.first().unwrap().conv_id, "oneone/u320");
    assert_eq!(full_convs.last().unwrap().conv_id, "oneone/u001");
}

#[test]
fn prepare_partition_batch_preserves_sender_uid_extracts_delete_ids_and_maps_types() {
    assert_eq!(msg_type_name(44), "chat.video.msg");
    assert_eq!(msg_type_name(19), "chat.video.msg");
    assert_eq!(msg_type_name(14), "chat.ecard");

    let gm = gmap(&[("GID_SENDER_1", "1000888", "Minh Nguyễn")]);
    let part = proto::Partition {
        id: "group/500001".to_string(),
        messages: vec![
            proto::SyncMessage {
                sender_id: "GID_SENDER_1".to_string(),
                timestamp: 1_000,
                global_id: "m_keep".to_string(),
                client_id: 111,
                content: r#"{"action":"action.open.reminder","title":"Họp 9h"}"#.to_string(),
                msg_type: 0,
                ..Default::default()
            },
            proto::SyncMessage {
                sender_id: "GID_SENDER_1".to_string(),
                timestamp: 2_000,
                global_id: "m_del_target".to_string(),
                client_id: 222,
                content: "tin sẽ bị xoá".to_string(),
                msg_type: 0,
                ..Default::default()
            },
            proto::SyncMessage {
                sender_id: "0".to_string(),
                timestamp: 3_000,
                global_id: "m_del_notice".to_string(),
                client_id: 333,
                content: r#"[{"globalDelMsgId":"m_del_target","clientDelMsgId":"222"}]"#
                    .to_string(),
                msg_type: 33,
                ..Default::default()
            },
        ],
    };

    let (thread, rows, conv_upd) =
        prepare_partition_batch(&part, &gm, "ME_GLOBAL", "999999").expect("prepared");
    assert_eq!(thread, "500001");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].sender, "Minh Nguyễn");
    assert_eq!(rows[0].sender_uid, "1000888");
    assert_eq!(rows[0].msg_type, "chat.ecard");
    assert_eq!(rows[2].msg_type, "chat.delete");
    assert_eq!(
        rows[2].delete_ids,
        vec!["m_del_target".to_string(), "222".to_string()]
    );
    assert_eq!(rows[2].sender_uid, "999999");

    let upd = conv_upd.expect("conv_upd");
    assert_eq!(upd.last_msg_id, "m_keep");
}

#[tokio::test]
async fn maybe_finish_round_skips_release_between_message_chunks_and_releases_once_at_end() {
    let (ctx, _dir) = sync_ctx("multi-chunk-release");
    let (ws_tx, mut ws_rx) = mpsc::unbounded_channel();
    ctx.set_ws_out(ws_tx);

    let ik = new_keypair().expect("ik");
    let convs: Vec<Conversation> = (1..=130)
        .map(|i| make_conv(&format!("oneone/u{i:03}"), 1, i as u64 * 1000))
        .collect();

    {
        let mut st = ctx.sync.lock().unwrap();
        st.running = true;
        st.phase = "conversation".into();
        st.sync_id = "sid_conv".into();
        st.ik = Some(ik);
        st.convs = convs;
        st.sync_type = 0;
        st.temp_key = "tk_qr".into();
        st.ussidx = 1;
        st.round_last = Some(0);
        st.round_seen.insert(0);
    }

    maybe_finish_round(&ctx, &ctx.sync, "sid_conv")
        .await
        .expect("conversation -> message pipeline");

    let mut sent_init = Vec::new();
    while let Ok(frame) = ws_rx.try_recv() {
        sent_init.push(frame);
    }
    let init_reqs: Vec<Value> = sent_init
        .iter()
        .filter(|(cmd, _, _)| *cmd == core_sync::CMD_SYNC_REQUEST)
        .map(|(_, _, b)| {
            assert!(b.len() <= MAX_SYNC_REQ_BYTES);
            serde_json::from_str::<Value>(b).unwrap()
        })
        .collect();
    assert_eq!(init_reqs.len(), MAX_OPEN_MESSAGE_SIDS);
    assert_eq!(init_reqs[0]["data"]["tempKey"], "tk_qr");
    assert_eq!(init_reqs[1]["data"]["tempKey"], "");
    assert_eq!(init_reqs[0]["data"]["syncType"], 0);
    assert_eq!(init_reqs[1]["data"]["syncType"], 0);
    assert_eq!(init_reqs[0]["data"]["ussidx"], 1);
    assert_eq!(init_reqs[1]["data"]["ussidx"], 2);
    assert_eq!(init_reqs[3]["data"]["ussidx"], 4);

    let sid0 = init_reqs[0]["data"]["syncId"].as_str().unwrap().to_string();
    let sid1 = init_reqs[1]["data"]["syncId"].as_str().unwrap().to_string();
    let sid2 = init_reqs[2]["data"]["syncId"].as_str().unwrap().to_string();
    let sid3 = init_reqs[3]["data"]["syncId"].as_str().unwrap().to_string();

    {
        let mut st = ctx.sync.lock().unwrap();
        let s = st.sessions.get_mut(&sid0).unwrap();
        s.round_last = Some(0);
        s.round_seen.insert(0);
    }
    maybe_finish_round(&ctx, &ctx.sync, &sid0)
        .await
        .expect("chunk 0 done -> pump chunk 4");

    let mut sent_after_0 = Vec::new();
    while let Ok(frame) = ws_rx.try_recv() {
        sent_after_0.push(frame);
    }
    let rel0: Vec<Value> = sent_after_0
        .iter()
        .filter(|(cmd, _, _)| *cmd == core_sync::CMD_SYNC_RELEASE)
        .map(|(_, _, b)| serde_json::from_str::<Value>(b).unwrap())
        .collect();
    assert_eq!(rel0.len(), 1);
    assert_eq!(rel0[0]["data"]["syncId"], sid0);
    assert_eq!(rel0[0]["data"]["reason"], core_sync::RELEASE_OUTDATED);
    let req4: Vec<Value> = sent_after_0
        .iter()
        .filter(|(cmd, _, _)| *cmd == core_sync::CMD_SYNC_REQUEST)
        .map(|(_, _, b)| serde_json::from_str::<Value>(b).unwrap())
        .collect();
    assert_eq!(req4.len(), 1);
    assert_eq!(
        req4[0]["data"]["req"]["queries"].as_array().unwrap().len(),
        18
    );
    let sid4 = req4[0]["data"]["syncId"].as_str().unwrap().to_string();

    for sid in [&sid1, &sid2, &sid3] {
        {
            let mut st = ctx.sync.lock().unwrap();
            let s = st.sessions.get_mut(sid).unwrap();
            s.round_last = Some(0);
            s.round_seen.insert(0);
        }
        maybe_finish_round(&ctx, &ctx.sync, sid).await.unwrap();
    }
    let mut sent_mid = Vec::new();
    while let Ok(frame) = ws_rx.try_recv() {
        sent_mid.push(frame);
    }
    assert!(
        !sent_mid
            .iter()
            .any(|(cmd, _, _)| *cmd == core_sync::CMD_SYNC_RELEASE)
    );

    {
        let mut st = ctx.sync.lock().unwrap();
        let s = st.sessions.get_mut(&sid4).unwrap();
        s.round_last = Some(0);
        s.round_seen.insert(0);
    }
    maybe_finish_round(&ctx, &ctx.sync, &sid4)
        .await
        .expect("all chunks done");

    let mut sent_final = Vec::new();
    while let Ok(frame) = ws_rx.try_recv() {
        sent_final.push(frame);
    }
    let releases: Vec<Value> = sent_final
        .iter()
        .filter(|(cmd, _, _)| *cmd == core_sync::CMD_SYNC_RELEASE)
        .map(|(_, _, b)| serde_json::from_str::<Value>(b).unwrap())
        .collect();
    assert_eq!(releases.len(), 4);
    assert_eq!(releases[0]["data"]["reason"], core_sync::RELEASE_OUTDATED);
    assert_eq!(releases[1]["data"]["reason"], core_sync::RELEASE_OUTDATED);
    assert_eq!(releases[2]["data"]["reason"], core_sync::RELEASE_OUTDATED);
    assert_eq!(releases[3]["data"]["reason"], core_sync::RELEASE_SUCCESS);

    let st = ctx.sync.lock().unwrap();
    assert!(st.done && !st.running);
    assert_eq!(st.final_finished_count, 130);
    let detail = progress_detail(&st);
    assert_eq!(detail.finished_conversations, 130);
    assert_eq!(detail.progress.conversations, 130);
    assert!(st.convs.is_empty());
    assert!(st.sessions.is_empty());
    assert!(st.finished.is_empty());
}

#[test]
fn message_content_preserves_mentions_from_property_ext_and_attaches() {
    let gm = gmap(&[("GID_AN_32CHARS_00000000000000000", "100002", "An")]);

    let m1 = proto::SyncMessage {
        global_id: "m1".into(),
        client_id: 101,
        msg_type: 0,
        sender_id: "u1".into(),
        timestamp: 1000,
        content: "Chào @An nhé".into(),
        meta: Some(proto::MetaData {
            property: Some(proto::Properties {
                ext: r#"{"mentions":[{"uid":"GID_AN_32CHARS_00000000000000000","pos":5,"len":3,"type":0}]}"#
                    .into(),
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    let (c1, t1) = message_content(&m1, "webchat", &gm);
    assert_eq!(t1, "Chào @An nhé");
    let v1: Value = serde_json::from_str(&c1).unwrap();
    assert_eq!(v1["mentions"][0]["uid"], "100002");
    assert_eq!(v1["mentions"][0]["pos"], 5);
    assert_eq!(v1["mentions"][0]["len"], 3);

    let m2 = proto::SyncMessage {
        global_id: "m2".into(),
        client_id: 102,
        msg_type: 0,
        sender_id: "u1".into(),
        timestamp: 2000,
        content: "@All họp".into(),
        meta: Some(proto::MetaData {
            attaches: vec![proto::Attach {
                params: r#"{"mentions":[{"uid":"-1","pos":0,"len":4,"type":1}]}"#.into(),
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    let (c2, t2) = message_content(&m2, "webchat", &gm);
    assert_eq!(t2, "@All họp");
    let v2: Value = serde_json::from_str(&c2).unwrap();
    assert_eq!(v2["mentions"][0]["uid"], "-1");
    assert_eq!(v2["mentions"][0]["type"], 1);
}

#[test]
fn oa_page_and_group_partitions_normalize_resolve_and_query_without_double_prefix() {
    assert_eq!(normalize_partition("oa/OA_GID_1"), "OA_GID_1");
    assert_eq!(normalize_partition("page/PAGE_GID_2"), "PAGE_GID_2");
    assert_eq!(normalize_partition("group/GRP_GID_3"), "GRP_GID_3");

    let gm = gmap(&[
        ("OA_GID_1", "555111", "Tiêm chủng Long Châu"),
        ("GRP_GID_3", "888333", "Nhóm Cư Dân Phú Đông"),
    ]);
    let (oa_id, oa_t, oa_n) = resolve_conversation("oa/OA_GID_1", 3, &gm, "MG", "me1");
    assert_eq!(
        (oa_id.as_str(), oa_t, oa_n.as_str()),
        ("555111", "oa", "Tiêm chủng Long Châu")
    );

    let (g_id, g_t, g_n) = resolve_conversation("group/GRP_GID_3", 2, &gm, "MG", "me1");
    assert_eq!(
        (g_id.as_str(), g_t, g_n.as_str()),
        ("888333", "group", "Nhóm Cư Dân Phú Đông")
    );

    let convs = vec![
        Conversation {
            conv_id: "oa/OA_GID_1".into(),
            conv_type: 3,
            last_ts: 9000,
            ..Default::default()
        },
        Conversation {
            conv_id: "page/PAGE_GID_2".into(),
            conv_type: 3,
            last_ts: 8000,
            ..Default::default()
        },
    ];
    let (qs, _, _) = build_queries_with_watermarks(
        &convs,
        &HashMap::new(),
        &HashSet::new(),
        &HashMap::new(),
        10,
    );
    assert_eq!(qs.len(), 2);
    assert_eq!(qs[0].partition, "oa/OA_GID_1");
    assert_eq!(qs[1].partition, "page/PAGE_GID_2");
}

#[tokio::test]
#[ignore]
async fn live_resolve_group_senders_and_repair_labels() {
    let dir = default_data_dir().expect("data_dir");
    let ctx = EngineContext::new_headless(dir).expect("ctx");
    let sess = SessionService::new(std::sync::Arc::new(ctx.clone()))
        .session_status()
        .await;
    assert!(sess.logged_in, "logged-in account required");
    let convs_before = ctx.db.conversations().len();
    let unresolved_before = ctx.db.unresolved_sender_ids(None, 2000).len();
    let repaired = ctx.db.repair_synced_message_labels();
    let t0 = Instant::now();
    let resolved = resolve_unknown_senders(&ctx, None, 1000).await;
    let unresolved_after = ctx.db.unresolved_sender_ids(None, 2000).len();
    let convs_after = ctx.db.conversations().len();
    println!(
        "[LIVE-RESOLVE] elapsed={:?} repaired_labels={} unresolved_before={} resolved={} unresolved_after={} convs_before={} convs_after={}",
        t0.elapsed(),
        repaired,
        unresolved_before,
        resolved,
        unresolved_after,
        convs_before,
        convs_after
    );
    assert!(convs_after <= convs_before + 5);
}

#[tokio::test]
#[ignore]
async fn live_run_full_sync_to_completion() {
    let dir = default_data_dir().expect("data_dir");
    let (tx, mut rx) = mpsc::unbounded_channel();
    let ctx = EngineContext::new_with_event_tx(dir, tx).expect("ctx");
    let sess = SessionService::new(std::sync::Arc::new(ctx.clone()))
        .session_status()
        .await;
    assert!(sess.logged_in, "logged-in account required");
    for i in 0..50 {
        if ctx.ws_ready() {
            break;
        }
        if i == 10 {
            crate::realtime::start(std::sync::Arc::new(ctx.clone()));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert!(ctx.ws_ready(), "WS failed to connect within 10s");

    let t0 = Instant::now();
    let init = start(&ctx).await.expect("sync::start");
    println!("[LIVE-SYNC] started: {init:?}");

    let deadline = Instant::now() + Duration::from_secs(180);
    let mut last_log = String::new();
    let mut finished = false;
    while Instant::now() < deadline {
        while let Ok(ev) = rx.try_recv() {
            if let DomainEvent::SyncProgress(payload) = ev {
                let line = format!(
                    "phase={} pct={} msgs={} convs={} status={} done={} err={:?}",
                    payload.phase,
                    payload.percent,
                    payload.messages,
                    payload.conversations,
                    payload.status,
                    payload.done,
                    payload.error,
                );
                if line != last_log {
                    println!("[LIVE-SYNC +{:.1}s] {line}", t0.elapsed().as_secs_f32());
                    last_log = line;
                }
            }
        }
        let st = status(&ctx.sync).expect("sync::status");
        if st.done || !st.running {
            println!(
                "[LIVE-SYNC FINAL +{:.1}s] {st:?}",
                t0.elapsed().as_secs_f32()
            );
            finished = true;
            assert!(
                st.error.is_none(),
                "sync finished with error: {:?}",
                st.error
            );
            assert!(st.done, "sync not done");
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    if !finished {
        let _ = cancel(&ctx).await;
        panic!("sync timeout after 180s");
    }
    let n_res = resolve_unknown_senders(&ctx, None, 1000).await;
    println!("[LIVE-SYNC] resolved unknown senders after sync: {n_res}");
}

#[test]
fn active_sync_id_persists_and_releases_orphan_on_ws_ready() {
    let dir = std::env::temp_dir().join(format!(
        "zaly-orphan-sid-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = EngineContext::new_headless(dir.clone()).expect("ctx");
    ctx.db
        .switch_account_with_master_key(&dir, "5000000001", &[0x77u8; 32])
        .expect("switch");

    super::ws_controls::persist_active_sync_id(&ctx, "orphan_sid_999");
    assert_eq!(
        ctx.db
            .setting(super::manager::ACTIVE_SYNC_ID_SETTING)
            .as_deref(),
        Some("orphan_sid_999")
    );

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ctx.set_ws_out(tx);

    super::ws_controls::release_orphan_sync_id(&ctx);
    let (cmd, sub, body) = rx.try_recv().expect("CMD_SYNC_RELEASE frame sent");
    assert_eq!(cmd, zalo_protocol::sync::CMD_SYNC_RELEASE);
    assert_eq!(sub, 0);
    assert!(body.contains("orphan_sid_999"), "body={body}");
    assert_eq!(
        ctx.db
            .setting(super::manager::ACTIVE_SYNC_ID_SETTING)
            .as_deref(),
        Some("")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn active_sync_id_cleared_after_up_to_date_and_full_message_completion() {
    let (ctx, _dir) = sync_ctx("active-sid-lifecycle");
    ctx.db
        .switch_account_with_master_key(&_dir.0, "5000000002", &[0x88u8; 32])
        .expect("switch");
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    ctx.set_ws_out(tx);

    // 1. Up-to-date branch (`chunks.is_empty()`): clears active_sync_id and releases conv SID.
    let guard = ctx.session_guard();
    let run_gen = {
        let mut st = ctx.sync.lock().expect("lock");
        st.running = true;
        st.done = false;
        st.phase = "conversation".into();
        st.run_gen = ctx.sync.bump_run_gen();
        st.sync_id = "conv_sid_up_to_date".into();
        st.convs.clear();
        st.run_gen
    };
    super::ws_controls::add_active_sync_id(&ctx, "conv_sid_up_to_date");
    super::pipeline_messages::start_message_pipeline(&ctx, &ctx.sync, run_gen, &guard)
        .await
        .expect("up-to-date pipeline");
    assert_eq!(
        ctx.db
            .setting(super::manager::ACTIVE_SYNC_ID_SETTING)
            .as_deref(),
        Some("")
    );
    let (cmd, _sub, body) = rx.try_recv().expect("CMD_SYNC_RELEASE for up-to-date");
    assert_eq!(cmd, zalo_protocol::sync::CMD_SYNC_RELEASE);
    assert!(body.contains("conv_sid_up_to_date"), "body={body}");

    // 2. Full message completion (`all_done`): tracks multiple SIDs and clears on completion.
    let run_gen2 = {
        let mut st = ctx.sync.lock().expect("lock");
        st.running = true;
        st.done = false;
        st.run_gen = ctx.sync.bump_run_gen();
        st.sync_id = "msg_sid_2".into();
        st.total_chunks = 1;
        st.done_chunks = 0;
        st.pending_chunks.clear();
        st.sessions.insert(
            "msg_sid_2".into(),
            super::manager::MsgSession {
                chunk_idx: 0,
                ek: new_keypair().expect("kp"),
                record: None,
                queries: vec![],
                round_to: HashMap::new(),
                counts: HashMap::new(),
                newest_ts: HashMap::new(),
                round_last: None,
                round_seen: HashSet::new(),
                done: false,
                released: false,
                reprepared: false,
                status_code: 5,
                last_activity: Instant::now(),
            },
        );
        st.session_order = vec!["msg_sid_2".into()];
        st.run_gen
    };
    super::ws_controls::add_active_sync_id(&ctx, "msg_sid_1");
    super::ws_controls::add_active_sync_id(&ctx, "msg_sid_2");
    super::ws_controls::remove_active_sync_id(&ctx, "msg_sid_1");
    assert_eq!(
        ctx.db
            .setting(super::manager::ACTIVE_SYNC_ID_SETTING)
            .as_deref(),
        Some("msg_sid_2")
    );
    super::pipeline_messages::on_message_session_finished(
        &ctx,
        &ctx.sync,
        "msg_sid_2",
        run_gen2,
        &guard,
    )
    .await
    .expect("all_done finish");
    assert_eq!(
        ctx.db
            .setting(super::manager::ACTIVE_SYNC_ID_SETTING)
            .as_deref(),
        Some("")
    );
    let (cmd2, _sub2, body2) = rx.try_recv().expect("CMD_SYNC_RELEASE for all_done");
    assert_eq!(cmd2, zalo_protocol::sync::CMD_SYNC_RELEASE);
    assert!(body2.contains("msg_sid_2"), "body2={body2}");

    // 3. Offline cancel retains active_sync_id so next WS connect releases it on phone.
    drop(rx);
    {
        let mut st = ctx.sync.lock().expect("lock");
        st.running = true;
        st.done = false;
        st.phase = "conversation".into();
        st.run_gen = ctx.sync.bump_run_gen();
        st.sync_id = "offline_sid_3".into();
        st.sessions.clear();
        st.session_order.clear();
    }
    super::ws_controls::add_active_sync_id(&ctx, "offline_sid_3");
    cancel(&ctx).await.expect("offline cancel");
    assert_eq!(
        ctx.db
            .setting(super::manager::ACTIVE_SYNC_ID_SETTING)
            .as_deref(),
        Some("offline_sid_3")
    );

    let (tx2, mut rx2) = tokio::sync::mpsc::unbounded_channel();
    ctx.set_ws_out(tx2);
    assert!(super::ws_controls::release_orphan_sync_id(&ctx));
    let (cmd3, _sub3, body3) = rx2.try_recv().expect("CMD_SYNC_RELEASE after reconnect");
    assert_eq!(cmd3, zalo_protocol::sync::CMD_SYNC_RELEASE);
    assert!(body3.contains("offline_sid_3"), "body3={body3}");
    assert_eq!(
        ctx.db
            .setting(super::manager::ACTIVE_SYNC_ID_SETTING)
            .as_deref(),
        Some("")
    );
}
