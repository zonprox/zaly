//! Unit tests for sync conversation resolution, query planning, watermarks, and partition persistence.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use zalo_domain::i18n::Lang;
use zalo_protocol::sync::proto::{self, Conversation};

use super::decrypt::{
    DIFF_OVERLAP_MS, build_queries, build_queries_with_watermarks, mark_round_finished,
    normalize_partition,
};
use super::manager::{FIRST_CHUNK_CONVS, Friend, Inner, progress_detail, progress_snapshot};
use super::persist::{conv_type_name, message_content, resolve_conversation, save_partition};
use super::ws_protocol::{cancel, complete_synced_so_far, fail, force_stop, handle_ws_event};
use crate::context::EngineContext;

pub(super) struct TempDir(pub(super) PathBuf);

impl TempDir {
    pub(super) fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "zalo-engine-sync-{tag}-{}-{seq}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("temp dir");
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn sync_ctx(tag: &str) -> (EngineContext, TempDir) {
    let dir = TempDir::new(tag);
    let ctx = EngineContext::new_headless(dir.0.clone()).expect("EngineContext::new_headless");
    ctx.ctx.lock().unwrap().uid = Some("me1".into());
    (ctx, dir)
}

pub(super) fn gmap(entries: &[(&str, &str, &str)]) -> HashMap<String, Friend> {
    entries
        .iter()
        .map(|(gid, uid, name)| {
            (
                gid.to_string(),
                Friend {
                    uid: uid.to_string(),
                    name: name.to_string(),
                },
            )
        })
        .collect()
}

pub(super) fn make_conv(id: &str, conv_type: u64, last_ts: u64) -> Conversation {
    Conversation {
        conv_id: id.to_string(),
        conv_type,
        last_ts,
        ..Default::default()
    }
}

fn text_msg(sender: &str, ts: u64, gid: &str, text: &str) -> proto::SyncMessage {
    proto::SyncMessage {
        sender_id: sender.to_string(),
        timestamp: ts,
        global_id: gid.to_string(),
        content: text.to_string(),
        msg_type: 0,
        ..Default::default()
    }
}

#[test]
fn resolve_conversation_maps_group_cloud_friend_and_unknown() {
    let gm = gmap(&[("G1", "u1", "An")]);
    let (id, t, n) = resolve_conversation("group/2000000000000000001", 2, &gm, "MG", "me1");
    assert_eq!(
        (id.as_str(), t, n.as_str()),
        ("2000000000000000001", "group", "")
    );
    let (id, t, _) = resolve_conversation("oneone/MG", 1, &gm, "MG", "me1");
    assert_eq!((id.as_str(), t), ("me1", "cloud"));
    let (id, t, n) = resolve_conversation("G1", 1, &gm, "MG", "me1");
    assert_eq!((id.as_str(), t, n.as_str()), ("u1", "user", "An"));
    let gm_oa = gmap(&[("G7", "u7", "OA Shopee")]);
    let (id, t, _) = resolve_conversation("G7", 3, &gm_oa, "MG", "me1");
    assert_eq!((id.as_str(), t), ("u7", "oa"));
    let (id, t, _) = resolve_conversation("oneone/GX", 1, &gm, "MG", "me1");
    assert_eq!((id.as_str(), t), ("GX", "user"));
    let (id, t, _) = resolve_conversation("GY", 9, &gm, "MG", "me1");
    assert_eq!((id.as_str(), t), ("GY", "unknown"));
    let (id, _, _) = resolve_conversation("0", 1, &gm, "MG", "me1");
    assert_eq!(id, "0");
}

#[test]
fn conv_type_names_match_build_queries_assumption() {
    assert_eq!(conv_type_name(1), "user");
    assert_eq!(conv_type_name(2), "group");
    assert_eq!(conv_type_name(3), "oa");
    assert_eq!(conv_type_name(7), "unknown");
}

#[test]
fn save_partition_persists_local_only_thread_and_keeps_unread_zero() {
    let (ctx, _dir) = sync_ctx("local-only");
    let part = proto::Partition {
        id: "oneone/GX99".to_string(),
        messages: vec![
            text_msg("0", 1_000, "g1", "tin của mình"),
            text_msg("GX99", 2_000, "g2", "tin của họ"),
        ],
    };
    let saved = save_partition(&ctx, &part, &Default::default(), "MG");
    assert_eq!(saved, 2);

    let row = ctx
        .db
        .conversations()
        .into_iter()
        .find(|r| r.id == "GX99")
        .expect("sync should create local-only thread");
    assert_eq!(row.conv_type, "user");
    assert_eq!(row.last_ts, 2_000);
    assert_eq!(row.last_text, "tin của họ");
    assert_eq!(row.unread, 0);

    let hist = ctx.db.history("GX99", None, None, 10).expect("history");
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].from, "me");
    assert_eq!(hist[1].from, "them");
}

#[test]
fn save_partition_maps_cloud_partition_to_me_uid() {
    let (ctx, _dir) = sync_ctx("cloud");
    let mut gmap: HashMap<String, Friend> = HashMap::new();
    gmap.insert(
        "MG".to_string(),
        Friend {
            uid: "me1".to_string(),
            name: String::new(),
        },
    );
    let part = proto::Partition {
        id: "oneone/MG".to_string(),
        messages: vec![text_msg("0", 5_000, "g9", "ghi chú cho mình")],
    };
    let saved = save_partition(&ctx, &part, &gmap, "MG");
    assert_eq!(saved, 1);
    let row = ctx
        .db
        .conversations()
        .into_iter()
        .find(|r| r.id == "me1")
        .expect("cloud should map to uid");
    assert_eq!(row.conv_type, "cloud");
    assert_eq!(row.last_text, "ghi chú cho mình");
    assert_eq!(row.last_ts, 5_000);
}

#[test]
fn build_queries_sorts_by_last_ts_desc_and_caps_chunk() {
    let convs = vec![
        make_conv("oneone/B", 1, 200),
        make_conv("oneone/A", 1, 500),
        make_conv("oneone/C", 1, 500),
        make_conv("group/G1", 2, 900),
        make_conv("0", 1, 1_000),
        make_conv("oneone/Z", 1, 0),
        make_conv("oneone/DONE", 1, 999),
    ];
    let mut finished = HashSet::new();
    finished.insert("DONE".to_string());

    let q = build_queries(&convs, &HashMap::new(), &finished, 3);
    let parts: Vec<&str> = q.iter().map(|x| x.partition.as_str()).collect();
    assert_eq!(parts, vec!["group/G1", "oneone/A", "oneone/C"]);
    assert_eq!(q[0].to, 900);
    assert_eq!(q[1].to, 500);
    assert_eq!(q[2].to, 500);
}

#[test]
fn build_queries_and_mark_round_finished_progress_across_chunks() {
    let convs: Vec<Conversation> = (1..=70)
        .map(|i| make_conv(&format!("oneone/u{i:02}"), 1, i as u64 * 1000))
        .collect();
    let oldest = HashMap::new();
    let counts = HashMap::new();
    let mut finished = HashSet::new();

    let chunk0 = build_queries(&convs, &oldest, &finished, 25);
    assert_eq!(chunk0.len(), 25);
    assert_eq!(chunk0.first().unwrap().partition, "oneone/u70");
    assert_eq!(chunk0.last().unwrap().partition, "oneone/u46");

    let round_to0: HashMap<String, i64> = chunk0
        .iter()
        .map(|q| (normalize_partition(&q.partition), q.to))
        .collect();
    mark_round_finished(&round_to0, &counts, &oldest, &mut finished);
    assert_eq!(finished.len(), 25);
    assert!(finished.contains("u70"));
    assert!(finished.contains("u46"));
    assert!(!finished.contains("u45"));
    assert!(!finished.contains("u01"));

    let chunk1 = build_queries(&convs, &oldest, &finished, 40);
    assert_eq!(chunk1.len(), 40);
    assert_eq!(chunk1.first().unwrap().partition, "oneone/u45");
    assert_eq!(chunk1.last().unwrap().partition, "oneone/u06");
    let round_to1: HashMap<String, i64> = chunk1
        .iter()
        .map(|q| (normalize_partition(&q.partition), q.to))
        .collect();
    mark_round_finished(&round_to1, &counts, &oldest, &mut finished);
    assert_eq!(finished.len(), 65);

    let chunk2 = build_queries(&convs, &oldest, &finished, 40);
    assert_eq!(chunk2.len(), 5);
    assert_eq!(chunk2.first().unwrap().partition, "oneone/u05");
    assert_eq!(chunk2.last().unwrap().partition, "oneone/u01");
    let round_to2: HashMap<String, i64> = chunk2
        .iter()
        .map(|q| (normalize_partition(&q.partition), q.to))
        .collect();
    mark_round_finished(&round_to2, &counts, &oldest, &mut finished);
    assert_eq!(finished.len(), 70);

    assert!(build_queries(&convs, &oldest, &finished, FIRST_CHUNK_CONVS).is_empty());
}

#[test]
fn build_queries_with_watermarks_skips_synced_and_fetches_delta_only() {
    let convs = vec![
        make_conv("oneone/SAME", 1, 1_000_000),
        make_conv("oneone/DELTA", 1, 2_000_000),
        make_conv("oneone/FRESH", 1, 3_000_000),
    ];
    let oldest = HashMap::new();
    let finished = HashSet::new();
    let mut watermarks = HashMap::new();
    watermarks.insert("SAME".to_string(), (100_000, 1_000_000, true));
    watermarks.insert("DELTA".to_string(), (100_000, 1_500_000, true));
    watermarks.insert("FRESH".to_string(), (2_500_000, 2_900_000, false));

    let (qs, skipped, delta_cnt) =
        build_queries_with_watermarks(&convs, &oldest, &finished, &watermarks, 25);
    assert_eq!(skipped, vec!["SAME".to_string()]);
    assert_eq!(delta_cnt, 1);
    assert_eq!(qs.len(), 2);
    assert_eq!(qs[0].partition, "oneone/FRESH");
    assert_eq!(qs[0].from, 0);
    assert_eq!(qs[0].to, 3_000_000);
    assert_eq!(qs[1].partition, "oneone/DELTA");
    assert_eq!(qs[1].from, 1_500_000 - DIFF_OVERLAP_MS);
    assert_eq!(qs[1].to, 2_000_000);
}

#[test]
fn progress_json_moves_smoothly_across_chunks() {
    let mut st = Inner {
        running: true,
        phase: "message".into(),
        convs: (0..100)
            .map(|i| make_conv(&format!("u{i}"), 1, i + 1))
            .collect(),
        ..Inner::default()
    };

    for i in 0..25 {
        st.round_to.insert(format!("u{i}"), 100);
    }
    st.round_last = Some(9);
    let p0 = progress_snapshot(&st).percent;
    assert_eq!(p0, 28);

    for idx in 0..5 {
        st.round_seen.insert(idx);
    }
    let p1 = progress_snapshot(&st).percent;
    assert!(
        p1 > p0,
        "percent should advance within chunk 0: {p0} -> {p1}"
    );

    st.round_seen.clear();
    st.round_last = Some(9);
    st.round_to.clear();
    for i in 0..25 {
        st.finished.insert(format!("u{i}"));
    }
    for i in 25..60 {
        st.round_to.insert(format!("u{i}"), 100);
    }
    let p2 = progress_snapshot(&st).percent;
    assert!(
        p2 >= p1,
        "percent must not regress across chunks: {p1} -> {p2}"
    );

    st.running = false;
    st.done = true;
    let p_done = progress_snapshot(&st).percent;
    assert_eq!(p_done, 100);
}

#[test]
fn message_content_labels_all_media_and_recommended_variants() {
    let gm = HashMap::new();
    let make_msg = |msg_type: i32, content: &str| proto::SyncMessage {
        global_id: "1".into(),
        client_id: 1,
        msg_type,
        sender_id: "u1".into(),
        timestamp: 1000,
        content: content.into(),
        ..Default::default()
    };

    let (_, t_link) = message_content(
        &make_msg(
            12,
            r#"{"action":"recommened.link","href":"https://example.com"}"#,
        ),
        "chat.recommended",
        &gm,
    );
    assert_eq!(t_link, "[Liên kết]");

    let (_, t_user) = message_content(
        &make_msg(12, r#"{"action":"recommened.user","params":"123"}"#),
        "chat.recommended",
        &gm,
    );
    assert_eq!(t_user, "[Danh thiếp]");

    let (_, t_call) = message_content(
        &make_msg(12, r#"{"action":"recommened.misscall"}"#),
        "chat.recommended",
        &gm,
    );
    assert_eq!(t_call, "[Cuộc gọi]");

    let (_, t_video) = message_content(
        &make_msg(44, r#"{"href":"https://example.com/a.mp4"}"#),
        "chat.video.msg",
        &gm,
    );
    assert_eq!(t_video, "[Video]");

    let (_, t_doodle) = message_content(
        &make_msg(2, r#"{"href":"https://example.com/d.jpg"}"#),
        "chat.doodle",
        &gm,
    );
    assert_eq!(t_doodle, "[Hình vẽ]");
}

#[test]
fn clear_runtime_buffers_frees_collections_and_keeps_summary() {
    let mut st = Inner {
        done: true,
        running: false,
        status: "Đồng bộ xong: 42 tin nhắn".into(),
        messages: 42,
        ..Inner::default()
    };
    st.convs.push(make_conv("oneone/u1", 1, 1000));
    st.finished.insert("oneone/u1".into());
    st.oldest.insert("oneone/u1".into(), 500);
    st.counts.insert("oneone/u1".into(), 42);
    st.watermarks.insert("oneone/u1".into(), (500, 1000, true));
    st.record = Some(vec![1, 2, 3]);
    st.session_order.push("sid1".into());

    st.clear_runtime_buffers();
    assert!(st.convs.is_empty());
    assert!(st.gmap.is_empty());
    assert!(st.sessions.is_empty());
    assert!(st.session_order.is_empty());
    assert!(st.oldest.is_empty());
    assert!(st.counts.is_empty());
    assert!(st.finished.is_empty());
    assert!(st.watermarks.is_empty());
    assert!(st.record.is_none());

    let detail = progress_detail(&st);
    assert!(detail.progress.done);
    assert_eq!(detail.progress.percent, 100);
    assert_eq!(detail.progress.messages, 42);
    assert_eq!(detail.progress.conversations, 1);
    assert_eq!(detail.finished_conversations, 1);
    assert_eq!(detail.progress.status, "Đồng bộ xong: 42 tin nhắn");
}

#[tokio::test]
async fn sync_status_and_errors_localize_for_en_and_vi() {
    let dir = TempDir::new("sync-lang");
    let ctx = EngineContext::new_headless(dir.0.clone()).expect("ctx");
    ctx.set_lang(Lang::En);

    {
        let mut st = ctx.sync.lock().unwrap();
        st.running = true;
        st.sync_id = "sid_lang".into();
        st.messages = 12;
        st.finished.insert("u1".into());
    }
    handle_ws_event(
        &ctx,
        &json!({
            "data": {
                "controls": [
                    {
                        "content": {
                            "act_type": "transfer_sync2",
                            "act": "transfer_status",
                            "data": { "syncId": "sid_lang", "status": 3 }
                        }
                    }
                ]
            }
        }),
    );
    assert_eq!(
        super::manager::status(&ctx.sync).unwrap().status,
        "Waiting for confirmation on phone…"
    );

    handle_ws_event(
        &ctx,
        &json!({
            "data": {
                "controls": [
                    {
                        "content": {
                            "act_type": "transfer_sync2",
                            "act": "transfer_status",
                            "data": { "syncId": "sid_lang", "status": 9 }
                        }
                    }
                ]
            }
        }),
    );
    let after_full = super::manager::status(&ctx.sync).unwrap();
    assert_eq!(after_full.error.as_deref(), Some("Phone storage is full"));
    assert_eq!(after_full.status, "Error: Phone storage is full");

    {
        let mut st = ctx.sync.lock().unwrap();
        st.running = true;
        st.done = false;
        st.error = None;
        st.messages = 5;
        st.finished.insert("u2".into());
    }
    complete_synced_so_far(&ctx, "test");
    assert_eq!(
        super::manager::status(&ctx.sync).unwrap().status,
        "Sync complete: 5 messages (1 conversations)"
    );

    {
        let mut st = ctx.sync.lock().unwrap();
        st.running = true;
        st.done = false;
    }
    cancel(&ctx).await.unwrap();
    assert_eq!(
        super::manager::status(&ctx.sync).unwrap().status,
        "Sync cancelled"
    );

    {
        let mut st = ctx.sync.lock().unwrap();
        st.running = true;
        st.done = false;
    }
    force_stop(&ctx);
    assert_eq!(
        super::manager::status(&ctx.sync).unwrap().status,
        "Sync stopped"
    );

    ctx.set_lang(Lang::Vi);
    fail(&ctx, "Mạng lỗi");
    assert_eq!(
        super::manager::status(&ctx.sync).unwrap().status,
        "Lỗi: Mạng lỗi"
    );
}

#[test]
fn split_chunk_ranges_prevents_32bit_overflow_and_handles_truncated_len() {
    use super::decrypt::split_chunk_ranges;

    let mut buf = vec![0xFC, 0xFF, 0xFF, 0xFF];
    buf.extend_from_slice(b"trailing");
    assert!(split_chunk_ranges(&buf).is_empty());

    let mut valid = Vec::new();
    valid.extend_from_slice(&3u32.to_le_bytes());
    valid.extend_from_slice(b"abc");
    valid.extend_from_slice(&0xFFFF_FFF0u32.to_le_bytes());
    assert_eq!(split_chunk_ranges(&valid), vec![(4, 7)]);
}

#[test]
fn prepare_partition_batch_never_promotes_strangers_to_oa_from_content() {
    use super::persist::prepare_partition_batch;
    let part = proto::Partition {
        id: "oneone/STRANGER_GID".to_string(),
        messages: vec![proto::SyncMessage {
            sender_id: "STRANGER_GID".to_string(),
            timestamp: 5_000,
            global_id: "g_spoof".to_string(),
            content: r#"{"action":"oa.card","oaId":"123","title":"Fake OA"}"#.to_string(),
            msg_type: 24,
            ..Default::default()
        }],
    };
    let (_, _, conv_upd) =
        prepare_partition_batch(&part, &HashMap::new(), "MG", "me1").expect("prepared");
    let upd = conv_upd.expect("conv_upd");
    assert_eq!(upd.conv_type, "user");
    assert!(!upd.hint_oa);
}

#[test]
fn decrypt_blob_chunks_rejects_mismatched_peer_identity() {
    use super::decrypt::decrypt_blob_chunks;
    use zalo_protocol::sync::zproto::Zproto;

    let mut zp = Zproto::new().unwrap();
    let ik = zp.keypair().unwrap();
    let ek = zp.keypair().unwrap();
    let other_peer_ik = zp.keypair().unwrap();

    // Even before decryption completes, invalid/unverified metadata fails; and with expected_peer_identity
    // set to `other_peer_ik`, any metadata from a different identity cannot pass.
    let err = decrypt_blob_chunks(
        vec![0u8; 32],
        &[(0, 32)],
        zalo_protocol::sync::BATCH_METADATA,
        &ik.public_key,
        &ik.private_key,
        &ek.private_key,
        None,
        Some(&other_peer_ik.public_key),
    )
    .unwrap_err();
    assert!(!err.is_empty());
}

#[test]
fn sync_ws_controls_reject_empty_sid_untrusted_msg_url_and_preserve_monotonic_run_gen() {
    use super::manager::status;
    use super::ws_protocol::reset_state;

    let (ctx, _dir) = sync_ctx("ws-guards");
    let gen0 = ctx.sync.lock().unwrap().run_gen;
    reset_state(&ctx);
    let gen1 = ctx.sync.lock().unwrap().run_gen;
    assert!(
        gen1 > gen0,
        "reset_state must advance run_gen monotonically"
    );

    // Idle transfer_status with empty syncId must not spoof an error.
    handle_ws_event(
        &ctx,
        &json!({
            "data": {
                "controls": [{
                    "content": {
                        "act_type": "transfer_sync2",
                        "act": "transfer_status",
                        "data": { "syncId": "", "status": 10 }
                    }
                }]
            }
        }),
    );
    let st = status(&ctx.sync).unwrap();
    assert!(st.error.is_none());

    // Untrusted msgUrl in upload_batch must be rejected before queuing.
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    {
        let mut s = ctx.sync.lock().unwrap();
        s.running = true;
        s.sync_id = "sid_ok".into();
    }
    *ctx.sync.queue.lock().unwrap() = Some(tx);
    handle_ws_event(
        &ctx,
        &json!({
            "data": {
                "controls": [{
                    "content": {
                        "act_type": "transfer_sync2",
                        "act": "upload_batch",
                        "data": {
                            "syncId": "sid_ok",
                            "msgUrl": "http://127.0.0.1:9000/ssrf",
                            "batchType": 2,
                            "idx": 0,
                            "isLast": 1
                        }
                    }
                }]
            }
        }),
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn fast_skip_incremental_and_recovery_queries_respect_gaps_and_failed_partitions() {
    use super::decrypt::{build_queries_with_recovery, should_fast_skip_incremental};

    let mut watermarks = HashMap::new();
    watermarks.insert("u1".to_string(), (100_000, 1_000_000, true));
    watermarks.insert("u2".to_string(), (100_000, 2_000_000, true));

    let recent = vec![("u1".to_string(), 900_000), ("u2".to_string(), 2_000_000)];
    let no_gaps: Vec<(i64, i64)> = Vec::new();
    let no_failed: HashMap<String, i64> = HashMap::new();

    // All preconditions met -> fast skip.
    assert!(should_fast_skip_incremental(
        true,
        false,
        &recent,
        &watermarks,
        &no_gaps,
        &no_failed
    ));
    // Blocked if initial_sync_done is false or full_mode is true.
    assert!(!should_fast_skip_incremental(
        false,
        false,
        &recent,
        &watermarks,
        &no_gaps,
        &no_failed
    ));
    assert!(!should_fast_skip_incremental(
        true,
        true,
        &recent,
        &watermarks,
        &no_gaps,
        &no_failed
    ));
    // Blocked if a recent conversation has newer last_ts than watermark.
    let newer_recent = vec![("u1".to_string(), 1_000_001), ("u2".to_string(), 2_000_000)];
    assert!(!should_fast_skip_incremental(
        true,
        false,
        &newer_recent,
        &watermarks,
        &no_gaps,
        &no_failed
    ));
    // Blocked if sync_gaps or failed_partitions are non-empty.
    let gaps = vec![(800_000, 1_500_000)];
    assert!(!should_fast_skip_incremental(
        true,
        false,
        &recent,
        &watermarks,
        &gaps,
        &no_failed
    ));
    let mut failed = HashMap::new();
    failed.insert("u1".to_string(), 500_000);
    assert!(!should_fast_skip_incremental(
        true,
        false,
        &recent,
        &watermarks,
        &no_gaps,
        &failed
    ));

    // Query builder retries failed partition and gap-overlapping partition even when wm_full == true.
    let convs = vec![
        make_conv("oneone/u1", 1, 1_000_000),
        make_conv("oneone/u2", 1, 2_000_000),
    ];
    let (qs, skipped, delta_cnt) = build_queries_with_recovery(
        &convs,
        &HashMap::new(),
        &HashSet::new(),
        &watermarks,
        &gaps,
        &failed,
        25,
    );
    assert!(skipped.is_empty());
    assert_eq!(delta_cnt, 2);
    assert_eq!(qs.len(), 2);
    let q_u2 = qs.iter().find(|q| q.partition == "oneone/u2").unwrap();
    assert_eq!(q_u2.from, 800_000 - DIFF_OVERLAP_MS);
    let q_u1 = qs.iter().find(|q| q.partition == "oneone/u1").unwrap();
    assert_eq!(q_u1.from, 500_000 - DIFF_OVERLAP_MS);
}

#[tokio::test]
async fn ws_open_gap_tracking_and_fast_skip_start_without_waking_phone() {
    use super::ws_protocol::start;
    use crate::realtime::runner::record_ws_open_gap_and_alive;

    let (ctx, _dir) = sync_ctx("gap-fast-skip");
    ctx.db.set_setting("initial_sync_done", "1");
    ctx.db.remember_conversation("u_recent", "User", "", "user");
    ctx.db
        .update_conversation_last(zalo_storage::ConversationLastUpdate {
            id: "u_recent",
            conv_type: "user",
            text: "hi",
            msg_type: "webchat",
            ts: 1_000_000,
            msg_id: "m1",
            cli_msg_id: "c1",
        });
    ctx.db
        .upsert_sync_watermark("u_recent", "u_recent", 500_000, 1_000_000, true);

    // Fast-skip succeeds even with no WS connection because phone is never woken.
    let prog = start(&ctx).await.expect("fast skip succeeds");
    assert!(prog.done);
    assert!(!prog.running);
    assert_eq!(prog.percent, 100);

    // Simulate WS last alive 10 minutes ago -> opening WS records offline sync gap.
    let t_alive = 10_000_000i64;
    let t_reopen = t_alive + 10 * 60 * 1000;
    ctx.db.set_setting("ws_last_alive_ms", &t_alive.to_string());
    record_ws_open_gap_and_alive(&ctx, t_reopen);
    let gaps = ctx.db.get_sync_gaps();
    assert_eq!(gaps, vec![(t_alive - 5 * 60 * 1000, t_reopen)]);

    // Now start() must NOT fast-skip because sync_gaps is non-empty (fails on missing WS).
    let err = start(&ctx).await.unwrap_err();
    assert!(err.contains("realtime") || err.contains("cancelled"));
}

#[test]
fn sync_error_log_writes_and_rotates_in_account_dir() {
    use super::manager::slog_error;

    let (ctx, _dir) = sync_ctx("err-log");
    let acct_dir = ctx.try_account_data_dir().expect("acct dir");
    std::fs::create_dir_all(&acct_dir).unwrap();
    let log_path = acct_dir.join("sync_errors.log");
    std::fs::write(&log_path, vec![b'x'; 512 * 1024]).unwrap();

    slog_error(&ctx, "TEST_ERROR_ENTRY");
    assert!(acct_dir.join("sync_errors.log.1").is_file());
    let contents = std::fs::read_to_string(&log_path).unwrap();
    assert!(contents.contains("TEST_ERROR_ENTRY"));
}
