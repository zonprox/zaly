//! Milestone M2A messaging engine tests: OA preload delete cutoff, cutoff-scoped delete_conversation,
//! stranger promotion, unread_mention propagation, alias @mention resolution, contact card, and folder extraction.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::json;
use zalo_domain::model::message::{MentionSpan, Message, QuoteMeta, RtfDocument, RtfLine, RtfRun};
use zalo_storage::CacheMessage;

use crate::context::EngineContext;
use crate::messaging::history::{apply_aliases_to_mentions, apply_aliases_to_messages};
use crate::messaging::moderation::finalize_delete_conversation_local;
use crate::messaging::send::build_contact_card_request;
use crate::messaging::send_forward::{extract_folder_zip_bytes, extract_received_folder};
use crate::messaging::threads_enrich::ingest_preload_messages_blocking;
use crate::messaging::threads_merge::{MergeSourcesInput, merge_thread_sources};
use crate::wire_mappers::thread::thread_from_value;

fn temp_engine_ctx(tag: &str) -> (Arc<EngineContext>, PathBuf) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("zaly-m2a-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    let ctx = Arc::new(EngineContext::new_headless(dir.clone()).expect("EngineContext"));
    ctx.db
        .switch_account_with_master_key(&dir, "1000000001", &[0x55u8; 32])
        .expect("switch_account");
    (ctx, dir)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn build_stored_zip(entries: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data, unix_mode) in entries {
        let name_bytes = name.as_bytes();
        let crc = crc32(data);
        let size = data.len() as u32;
        let local_offset = out.len() as u32;

        // Local file header (30 bytes + name + data)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // STORE
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header (46 bytes + name)
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        let made_by = if unix_mode.is_some() {
            0x031Eu16
        } else {
            0x0014u16
        };
        central.extend_from_slice(&made_by.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        let ext_attr = unix_mode.map(|m| m << 16).unwrap_or(0);
        central.extend_from_slice(&ext_attr.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory (22 bytes)
    let count = entries.len() as u16;
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn oa_preload_ignores_deleted_oa_msgs_and_accepts_newer_oa_message() {
    let (ctx, dir) = temp_engine_ctx("oa-del");
    ctx.db.remember_conversation("oa_99", "ZaloPay", "", "oa");
    assert!(ctx.db.cache_message(&CacheMessage {
        thread_id: "oa_99",
        direction: "them",
        sender: "ZaloPay",
        text: "Old OA broadcast",
        ts: 4_000,
        msg_id: Some("oa_old"),
        msg_type: "chat.oa",
        ..Default::default()
    }));

    finalize_delete_conversation_local(&ctx, "oa_99", 5_000).expect("delete OA before 5000");
    assert_eq!(
        ctx.db.get_deleted_thread_cutoff("oa_99").unwrap(),
        Some(5_000)
    );

    let guard = ctx.session_guard();
    let old_oa = json!({
        "uidFrom": "oa_99",
        "idTo": "1000000001",
        "msgId": "oa_old_replayed",
        "msgType": "webchat",
        "content": "Old OA broadcast",
        "ts": "4500",
        "paramsExt": { "countUnread": 1 }
    });
    let (unread, last_by_thread, _, _, _, had_new_oa) = ingest_preload_messages_blocking(
        &ctx,
        &guard,
        "1000000001",
        &HashMap::new(),
        vec![(old_oa, false, true)],
    )
    .expect("ingest old OA");
    assert!(!unread.contains("oa_99"));
    assert!(!last_by_thread.contains_key("oa_99"));
    assert!(!had_new_oa);
    assert!(ctx.db.history("oa_99", None, None, 10).unwrap().is_empty());

    // Even if OA is in the friend/registry list, merge_thread_sources must keep it cleared.
    let mut out = vec![json!({
        "id": "oa_99",
        "name": "ZaloPay",
        "oa": true,
        "last": "",
        "lastTs": 0,
        "unread": 0
    })];
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &last_by_thread,
        unread: &unread,
        watermarks: &HashMap::new(),
        registry: &ctx.db.conversations(),
        db: &ctx.db,
        me_uid: "1000000001",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    assert_eq!(out[0]["last"], "");
    assert_eq!(out[0]["unread"], 0);

    // A newer OA message (ts > deleted_at_ms) MUST be ingested and appear cleanly.
    let new_oa = json!({
        "uidFrom": "oa_99",
        "idTo": "1000000001",
        "msgId": "oa_new_1",
        "msgType": "webchat",
        "content": "New receipt",
        "ts": "6500",
        "paramsExt": { "countUnread": 1 }
    });
    let (unread2, last2, _, _, _, had_new_oa2) = ingest_preload_messages_blocking(
        &ctx,
        &guard,
        "1000000001",
        &HashMap::new(),
        vec![(new_oa, false, true)],
    )
    .expect("ingest new OA");
    assert!(had_new_oa2);
    assert!(unread2.contains("oa_99"));
    assert_eq!(last2.get("oa_99").map(|x| x.1), Some(6_500));
    assert_eq!(ctx.db.history("oa_99", None, None, 10).unwrap().len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn delete_conversation_local_preserves_newer_messages_and_propagates_db_error() {
    let (ctx, dir) = temp_engine_ctx("del-conv");
    ctx.db.remember_conversation("u_peer", "Peer", "", "user");
    assert!(ctx.db.cache_message(&CacheMessage {
        thread_id: "u_peer",
        direction: "them",
        sender: "Peer",
        text: "Before cutoff",
        ts: 1_500,
        msg_id: Some("m1"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(ctx.db.cache_message(&CacheMessage {
        thread_id: "u_peer",
        direction: "them",
        sender: "Peer",
        text: "Arrived while deleting",
        ts: 2_500,
        msg_id: Some("m2"),
        msg_type: "webchat",
        ..Default::default()
    }));

    finalize_delete_conversation_local(&ctx, "u_peer", 2_000).expect("cutoff delete");
    let hist = ctx.db.history("u_peer", None, None, 10).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].msg_id, "m2");

    // Simulate SQLite error during local delete -> must return Err rather than Ok(()).
    {
        let conn = ctx.db.conn.lock().unwrap();
        conn.execute_batch(
            "CREATE TRIGGER fail_msg_del BEFORE DELETE ON messages
             BEGIN
                 SELECT RAISE(ABORT, 'disk write denied');
             END;",
        )
        .unwrap();
    }
    let err = finalize_delete_conversation_local(&ctx, "u_peer", 3_000)
        .expect_err("must return Err when local DB delete fails");
    assert!(err.contains("disk write denied"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stranger_promotion_on_reply_and_unread_mention_propagation() {
    let (ctx, dir) = temp_engine_ctx("stranger-mention");
    ctx.db
        .remember_conversation("u_str", "Stranger", "", "stranger");
    assert!(ctx.db.cache_message(&CacheMessage {
        thread_id: "u_str",
        direction: "them",
        sender: "Stranger",
        text: "Hi there",
        ts: 1_000,
        msg_id: Some("ms1"),
        msg_type: "webchat",
        ..Default::default()
    }));

    let mut out = Vec::new();
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &ctx.db.conversations(),
        db: &ctx.db,
        me_uid: "me_1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    let before = out.iter().find(|v| v["id"] == "u_str").unwrap();
    assert_eq!(before["isFriend"], false);

    // Outbound reply promotes stranger out of Strangers into active user conversations.
    ctx.db
        .mark_stranger_replied("u_str")
        .expect("mark stranger replied");
    let conv_after = ctx
        .db
        .conversations()
        .into_iter()
        .find(|c| c.id == "u_str")
        .unwrap();
    assert_eq!(conv_after.conv_type, "user");

    let mut out2 = Vec::new();
    merge_thread_sources(MergeSourcesInput {
        out: &mut out2,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &ctx.db.conversations(),
        db: &ctx.db,
        me_uid: "me_1",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    let promoted = out2.iter().find(|v| v["id"] == "u_str").unwrap();
    assert_eq!(promoted["isFriend"], true);

    // Group unread mention detection -> Thread.unread_mention == true, cleared on mark_thread_read.
    ctx.db.remember_conversation("g_1", "Team", "", "group");
    assert!(ctx.db.cache_message(&CacheMessage {
        thread_id: "g_1",
        direction: "them",
        sender: "Bob",
        sender_uid: "u_bob",
        text: "Hey @Me check this",
        ts: 2_000,
        msg_id: Some("mg1"),
        msg_type: "webchat",
        content: r#"{"mentions":[{"uid":"me_1","pos":4,"len":3}]}"#,
        ..Default::default()
    }));
    ctx.db
        .update_conversation_last(zalo_storage::ConversationLastUpdate {
            id: "g_1",
            conv_type: "group",
            text: "Hey @Me check this",
            msg_type: "webchat",
            ts: 2_000,
            msg_id: "mg1",
            cli_msg_id: "",
        });
    ctx.db
        .set_conversation_flags("g_1", None, None, None, Some(1));

    let mut gout = vec![json!({"id": "g_1", "name": "Team", "group": true})];
    merge_thread_sources(MergeSourcesInput {
        out: &mut gout,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &ctx.db.conversations(),
        db: &ctx.db,
        me_uid: "me_1",
        names: &HashMap::new(),
        group_ids: &HashSet::from(["g_1".to_string()]),
    });
    assert_eq!(gout[0]["unreadMention"], true);
    let parsed_thread = thread_from_value(&gout[0], &[], &[]);
    assert!(parsed_thread.unread_mention);

    ctx.db.mark_thread_read("g_1");
    let mut gout2 = vec![json!({"id": "g_1", "name": "Team", "group": true})];
    merge_thread_sources(MergeSourcesInput {
        out: &mut gout2,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &ctx.db.conversations(),
        db: &ctx.db,
        me_uid: "me_1",
        names: &HashMap::new(),
        group_ids: &HashSet::from(["g_1".to_string()]),
    });
    assert_eq!(gout2[0]["unreadMention"], false);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn history_resolves_contact_aliases_onto_mentions_sender_and_quote_owner() {
    let (ctx, dir) = temp_engine_ctx("alias-mentions");
    let guard = ctx.session_guard();
    ctx.store_aliases(
        &guard,
        HashMap::from([("u_alice".to_string(), "Sister Alice".to_string())]),
    );

    // "👋 " = 3 UTF-16 code units; "@Alice" = 6 UTF-16 code units; " & " = 3; "@All" = 4.
    let mut msg = Message {
        id: "m1".into(),
        text: "👋 @Alice & @All!".into(),
        mine: false,
        sender: "Alice Original".into(),
        sender_uid: "u_alice".into(),
        mentions: vec![
            MentionSpan {
                uid: "u_alice".into(),
                pos: 3,
                len: 6,
            },
            MentionSpan {
                uid: "-1".into(),
                pos: 12,
                len: 4,
            },
        ],
        quote: Some(QuoteMeta {
            owner: "Alice Original".into(),
            owner_id: "u_alice".into(),
            msg: "prev".into(),
            ..Default::default()
        }),
        ..Default::default()
    };

    let mut list = vec![msg.clone()];
    apply_aliases_to_messages(&ctx, &mut list);
    msg = list.pop().unwrap();

    assert_eq!(msg.sender, "Sister Alice");
    assert_eq!(msg.quote.as_ref().unwrap().owner, "Sister Alice");
    assert_eq!(msg.text, "👋 @Sister Alice & @All!");
    assert_eq!(msg.mentions[0].pos, 3);
    assert_eq!(msg.mentions[0].len, "@Sister Alice".encode_utf16().count());
    assert_eq!(msg.mentions[1].pos, 3 + msg.mentions[0].len + 3);
    assert_eq!(msg.mentions[1].len, 4);

    // Direct helper check with empty aliases is a no-op.
    let mut untouched = "👋 @Alice".to_string();
    let mut spans = vec![MentionSpan {
        uid: "u_alice".into(),
        pos: 3,
        len: 6,
    }];
    apply_aliases_to_mentions(&mut untouched, &mut spans, &HashMap::new());
    assert_eq!(untouched, "👋 @Alice");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn contact_card_request_respects_include_phone_and_route() {
    let (_, host_1v1, path_1v1, body_no_phone) =
        build_contact_card_request(false, "t_1", "u_2", false, 999, "imei-1");
    assert_eq!(host_1v1, "https://tt-chat4-wpa.chat.zalo.me");
    assert_eq!(path_1v1, "/api/message/sendfriend");
    assert_eq!(body_no_phone["toid"], "t_1");
    assert_eq!(body_no_phone["userId"], "u_2");
    assert_eq!(body_no_phone["phoneReq"], 0);

    let (_, host_grp, path_grp, body_with_phone) =
        build_contact_card_request(true, "g_1", "u_2", true, 1000, "imei-1");
    assert_eq!(host_grp, "https://tt-group-wpa.chat.zalo.me");
    assert_eq!(path_grp, "/api/group/sendfriend");
    assert_eq!(body_with_phone["grid"], "g_1");
    assert_eq!(body_with_phone["phoneReq"], 1);
}

#[tokio::test]
async fn extract_received_folder_enforces_zip_bounds_and_rejects_unsafe_entries() {
    let (ctx, dir) = temp_engine_ctx("folder-extract");
    let valid_zip = build_stored_zip(&[
        ("docs/readme.txt", b"hello folder", Some(0o100_644)),
        ("sub/data.json", br#"{"ok":true}"#, Some(0o100_644)),
    ]);
    let zip_path = dir.join("folder.zip");
    std::fs::write(&zip_path, &valid_zip).unwrap();

    let dest_ok = dir.join("extracted_ok");
    let extracted = extract_received_folder(&ctx, &zip_path.to_string_lossy(), &dest_ok)
        .await
        .expect("valid folder zip extracts");
    assert_eq!(extracted.len(), 2);
    assert_eq!(
        std::fs::read_to_string(dest_ok.join("docs/readme.txt")).unwrap(),
        "hello folder"
    );

    // Reject path traversal (`../evil.txt`).
    let traversal_zip = build_stored_zip(&[("../evil.txt", b"pwn", Some(0o100_644))]);
    let trav_err = extract_folder_zip_bytes(&traversal_zip, &dir.join("dest_trav"))
        .expect_err("must reject traversal");
    assert!(trav_err.contains("traversal") || trav_err.contains("unsafe"));

    // Reject Windows reserved device names (`CON.txt`).
    let reserved_zip = build_stored_zip(&[("folder/CON.txt", b"bad", Some(0o100_644))]);
    let res_err = extract_folder_zip_bytes(&reserved_zip, &dir.join("dest_res"))
        .expect_err("must reject Windows reserved name");
    assert!(res_err.contains("reserved"));

    // Reject symlinks (`0o120_777`).
    let symlink_zip = build_stored_zip(&[("link", b"/etc/passwd", Some(0o120_777))]);
    let sym_err = extract_folder_zip_bytes(&symlink_zip, &dir.join("dest_sym"))
        .expect_err("must reject symlink entry");
    assert!(sym_err.contains("symlink"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn extract_folder_meta_distinguishes_regular_share_file_from_genuine_folder() {
    use crate::messaging::send_forward::{build_forward_payload, folder_download_url_from_fdata};
    use crate::wire_mappers::message_content::extract_folder_meta;

    // Regular uploaded/forwarded `share.file` has fType=1, fileCount=0, fdata="{}"
    let regular = json!({
        "title": "report.pdf",
        "href": "https://cdn.zadn.vn/report.pdf",
        "params": "{\"fType\":1,\"fileCount\":0,\"fdata\":\"{}\"}"
    });
    assert!(
        extract_folder_meta("share.file", &regular).is_none(),
        "regular share.file with fType=1, fileCount=0, fdata={{}} must not be classified as folder"
    );

    let regular_null = json!({
        "params": {"fType": 1, "fileCount": 0, "fdata": "null"}
    });
    assert!(extract_folder_meta("share.file", &regular_null).is_none());

    // Genuine Zalo PC folder has fileCount > 0 and/or non-empty fdata metadata
    let genuine_folder = json!({
        "title": "Docs",
        "params": "{\"fType\":1,\"fileCount\":3,\"fdata\":\"{\\\"fileUrl\\\":\\\"https://cdn.zadn.vn/docs.zip\\\"}\"}"
    });
    let meta = extract_folder_meta("share.file", &genuine_folder)
        .expect("genuine Zalo PC folder must produce FolderAttachmentMeta");
    assert_eq!(meta.file_count, 3);
    assert!(meta.fdata_json.contains("docs.zip"));

    // Forward payload for regular share.file does not masquerade as a folder
    let (_ft, _mt, fw_info) = build_forward_payload("share.file", &regular);
    assert_eq!(fw_info["fileCount"], 0);
    assert_eq!(fw_info["fdata"], "{}");

    // Empty / "{}" / "null" fdata must return None so callers fall back to attachment href
    assert!(folder_download_url_from_fdata("{}").is_none());
    assert!(folder_download_url_from_fdata("null").is_none());
    assert_eq!(
        folder_download_url_from_fdata(r#"{"fileUrl":"https://cdn.zadn.vn/docs.zip"}"#).as_deref(),
        Some("https://cdn.zadn.vn/docs.zip")
    );
}

#[test]
fn apply_aliases_to_messages_updates_rtf_mention_runs() {
    let (ctx, dir) = temp_engine_ctx("rtf-alias");
    let guard = ctx.session_guard();
    ctx.store_aliases(
        &guard,
        HashMap::from([("u_alice".to_string(), "Ali".to_string())]),
    );

    let mut msg = Message {
        id: "m_rtf_1".into(),
        mine: false,
        sender: "Alice".into(),
        sender_uid: "u_alice".into(),
        text: "Hello @Alice!".into(),
        mentions: vec![MentionSpan {
            uid: "u_alice".into(),
            pos: 6,
            len: 6,
        }],
        rtf: Some(RtfDocument {
            lines: vec![RtfLine {
                runs: vec![
                    RtfRun {
                        text: "Hello ".into(),
                        ..Default::default()
                    },
                    RtfRun {
                        text: "@Alice!".into(),
                        bold: true,
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }),
        ..Default::default()
    };

    apply_aliases_to_messages(&ctx, std::slice::from_mut(&mut msg));
    assert_eq!(msg.sender, "Ali");
    assert_eq!(msg.text, "Hello @Ali!");
    assert_eq!(msg.mentions[0].len, 4);
    let rtf = msg.rtf.as_ref().expect("rtf present");
    assert_eq!(rtf.lines[0].runs[1].text, "@Ali!");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn stranger_promotion_applies_to_sticker_gif_and_threads_local_instant() {
    let (ctx, dir) = temp_engine_ctx("stranger-non-text");
    let guard = ctx.session_guard();

    // Incoming message from stranger `u_stk` and `u_gif`
    for uid in ["u_stk", "u_gif"] {
        ctx.db.cache_message(&CacheMessage {
            thread_id: uid,
            direction: "them",
            sender: uid,
            sender_uid: uid,
            text: "hi",
            ts: 1_000,
            msg_id: Some("m_in"),
            cli_msg_id: None,
            msg_type: "webchat",
            content: "\"hi\"",
        });
        ctx.db
            .update_conversation_last(zalo_storage::ConversationLastUpdate {
                id: uid,
                conv_type: "stranger",
                text: "hi",
                msg_type: "webchat",
                ts: 1_000,
                msg_id: "m_in",
                cli_msg_id: "",
            });
    }

    // Before reply: threads_local_instant reports is_friend = false
    let before = crate::messaging::threads::threads_local_instant(&ctx);
    assert!(before.iter().all(|t| !t.is_friend));

    // Reply via sticker to u_stk and GIF to u_gif
    crate::stickers::packs::record_sent_sticker_if_same_session(
        &ctx,
        &guard,
        crate::stickers::packs::SentStickerRecord {
            thread_id: "u_stk",
            is_group: false,
            sticker_id: 1,
            cat_id: 2,
            sticker_type: 7,
            client_id: 2_000,
            cli_id: "c1",
            msg_id: Some("m1"),
        },
    )
    .expect("sticker record");
    crate::stickers::gif::record_sent_gif_if_same_session(
        &ctx,
        &guard,
        crate::stickers::gif::SentGifRecord {
            thread_id: "u_gif",
            gif_url: "https://cdn.zadn.vn/a.gif",
            thumb: "",
            w: 100,
            h: 100,
            client_id: 2_001,
        },
    )
    .expect("gif record");

    let after = crate::messaging::threads::threads_local_instant(&ctx);
    for uid in ["u_stk", "u_gif"] {
        let th = after.iter().find(|t| t.id == uid).expect("thread row");
        assert!(
            th.is_friend,
            "{uid} must be promoted after outbound sticker/gif reply"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}
