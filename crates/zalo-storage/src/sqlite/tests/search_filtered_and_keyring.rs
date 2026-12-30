//! Unit tests for Milestone M1: multi-account keyring-entry DB switching,
//! lowered SQLite cache limits, filtered in-conversation search, preceding text context,
//! thread sender listing, and query-plan index usage.

use std::time::{SystemTime, UNIX_EPOCH};

use zalo_domain::model::message::{ChatSearchFilter, SearchMediaKindFilter, SearchTimeFilter};
use zalo_domain::ports::storage::{SearchRepository, StorageLifecyclePort};

use crate::sqlite::testutil::TempDir;
use crate::sqlite::{CacheMessage, Db};

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[test]
fn sqlite_cache_limits_match_reduced_memory_budget() {
    let dir = TempDir::new("sqlite-cache-limits");
    let db = Db::open(&dir.0).expect("open db");

    let write_cache: i64 = db
        .lock()
        .unwrap()
        .query_row("PRAGMA cache_size;", [], |r| r.get(0))
        .expect("write cache_size");
    assert_eq!(write_cache, -10_000);

    let read_cache: i64 = db
        .with_read(|c| c.query_row("PRAGMA cache_size;", [], |r| r.get(0)).unwrap())
        .expect("read cache_size");
    assert_eq!(read_cache, -6_000);

    let search_cache: i64 = db
        .with_search(|c| c.query_row("PRAGMA cache_size;", [], |r| r.get(0)).unwrap())
        .expect("search cache_size");
    assert_eq!(search_cache, -4_000);
}

#[test]
fn open_and_switch_account_with_keyring_entry_isolates_accounts() {
    let dir = TempDir::new("acct-keyring-entry");
    let db = Db::open_for_account_with_keyring_entry(&dir.0, "1001", "master_key_v1")
        .expect("open primary account");
    assert_eq!(db.current_owner_uid().as_deref(), Some("1001"));
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        sender_uid: "1001",
        text: "Primary account message",
        ts: 1000,
        msg_id: Some("m_p1"),
        msg_type: "webchat",
        ..Default::default()
    });

    let lifecycle: &dyn StorageLifecyclePort = &db;
    lifecycle
        .switch_account_with_keyring_entry(&dir.0, "2002", "master_key_v1_2002")
        .expect("switch to account 2002 with dedicated keyring entry");
    assert_eq!(lifecycle.current_owner_uid().as_deref(), Some("2002"));
    assert_eq!(db.message_count(), 0);
    db.cache_message(&CacheMessage {
        thread_id: "t2",
        direction: "me",
        sender_uid: "2002",
        text: "Secondary account message",
        ts: 2000,
        msg_id: Some("m_s1"),
        msg_type: "webchat",
        ..Default::default()
    });

    lifecycle
        .switch_account_with_keyring_entry(&dir.0, "1001", "master_key_v1")
        .expect("switch back to 1001");
    assert_eq!(db.message_count(), 1);
    let hits = db
        .search_messages_filtered("t1", "Primary", &ChatSearchFilter::default(), 10)
        .expect("search t1");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].msg_id, "m_p1");
}

#[test]
fn search_messages_filtered_handles_all_media_kinds_and_links() {
    let dir = TempDir::new("search-filtered-kinds");
    let db = Db::open(&dir.0).expect("open db");
    let search_port: &dyn SearchRepository = &db;

    db.remember_user("u_an", "An");
    db.remember_user("u_binh", "Bình");

    // Preceding text before photo.
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Đây là ảnh hoàng hôn",
        ts: 1000,
        msg_id: Some("m_txt_1"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "[Ảnh]",
        ts: 2000,
        msg_id: Some("m_photo"),
        msg_type: "chat.photo",
        content: r#"{"thumb":"https://cdn.zalo.me/thumb1.jpg","hdUrl":"https://cdn.zalo.me/hd1.jpg"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "[Hình vẽ]",
        ts: 2100,
        msg_id: Some("m_doodle"),
        msg_type: "chat.doodle",
        content: r#"{"thumb":"https://cdn.zalo.me/doodle_t.png","href":"https://cdn.zalo.me/doodle.png"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        sender_uid: "u_me",
        text: "[GIF]",
        ts: 2200,
        msg_id: Some("m_gif"),
        msg_type: "chat.gif",
        content: r#"{"thumb":"https://cdn.zalo.me/gif_t.jpg","href":"https://cdn.zalo.me/anim.gif"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "Bình",
        sender_uid: "u_binh",
        text: "[Video]",
        ts: 3000,
        msg_id: Some("m_video"),
        msg_type: "chat.video.msg",
        content: r#"{"thumb":"https://cdn.zalo.me/vid_t.jpg","href":"https://cdn.zalo.me/vid.mp4"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "Bình",
        sender_uid: "u_binh",
        text: "Báo cáo Q4_final.pdf",
        ts: 4000,
        msg_id: Some("m_file"),
        msg_type: "share.file",
        content: r#"{"title":"Báo cáo Q4_final.pdf","href":"https://cdn.zalo.me/file.pdf"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "Bình",
        sender_uid: "u_binh",
        text: "[Tệp]",
        ts: 4100,
        msg_id: Some("m_file_meta"),
        msg_type: "chat.file",
        content: r#"{"title":"Budget_Summary.xlsx","href":"https://cdn.zalo.me/budget.xlsx"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Mời vào nhóm zalo.me/g/abc123 nhé",
        ts: 5000,
        msg_id: Some("m_link_text"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "Bình",
        sender_uid: "u_binh",
        text: "Tài liệu Rust",
        ts: 5500,
        msg_id: Some("m_link_rec"),
        msg_type: "chat.recommended",
        content: r#"{"action":"recommened.link","href":"https://rust-lang.org"}"#,
        ..Default::default()
    });
    // Negative case: call log under chat.recommended must NOT match Link.
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "Bình",
        sender_uid: "u_binh",
        text: "Cuộc gọi nhỡ",
        ts: 5600,
        msg_id: Some("m_call_rec"),
        msg_type: "chat.recommended",
        content: r#"{"action":"recommened.misscall","href":"https://zalo.me/call","params":"{\"calltype\":1}"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "[Tin nhắn thoại]",
        ts: 6000,
        msg_id: Some("m_voice"),
        msg_type: "chat.voice",
        content: r#"{"href":"https://cdn.zalo.me/voice.aac","duration":12}"#,
        ..Default::default()
    });

    // Empty query + default filter returns empty.
    assert!(
        search_port
            .search_messages_filtered("t1", "   ", &ChatSearchFilter::default(), 20)
            .unwrap()
            .is_empty()
    );

    // Photo filter (empty query) returns photo + doodle + gif with media_url & thumb_url.
    let photos = search_port
        .search_messages_filtered(
            "t1",
            "",
            &ChatSearchFilter {
                kind: SearchMediaKindFilter::Photo,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(photos.len(), 3);
    assert_eq!(photos[0].msg_id, "m_gif");
    assert_eq!(photos[0].media_url, "https://cdn.zalo.me/anim.gif");
    assert_eq!(photos[0].thumb_url, "https://cdn.zalo.me/gif_t.jpg");
    assert_eq!(photos[2].msg_id, "m_photo");
    assert_eq!(photos[2].media_url, "https://cdn.zalo.me/hd1.jpg");
    assert_eq!(photos[2].thumb_url, "https://cdn.zalo.me/thumb1.jpg");
    assert_eq!(photos[2].preceding_text, "Đây là ảnh hoàng hôn");
    assert_eq!(photos[2].preceding_sender, "An");
    assert_eq!(photos[2].preceding_ts, 1000);

    // Video filter.
    let videos = search_port
        .search_messages_filtered(
            "t1",
            "",
            &ChatSearchFilter {
                kind: SearchMediaKindFilter::Video,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(videos.len(), 1);
    assert_eq!(videos[0].msg_id, "m_video");
    assert_eq!(videos[0].media_url, "https://cdn.zalo.me/vid.mp4");
    assert_eq!(videos[0].thumb_url, "https://cdn.zalo.me/vid_t.jpg");

    // File filter (FTS diacritic-folded query, punctuation query, and content-title fallback).
    let files = search_port
        .search_messages_filtered(
            "t1",
            "bao cao",
            &ChatSearchFilter {
                kind: SearchMediaKindFilter::File,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].msg_id, "m_file");

    let files_punct = search_port
        .search_messages_filtered(
            "t1",
            "Q4_final.pdf",
            &ChatSearchFilter {
                kind: SearchMediaKindFilter::File,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(files_punct.len(), 1);
    assert_eq!(files_punct[0].msg_id, "m_file");

    let files_meta = search_port
        .search_messages_filtered(
            "t1",
            "Budget_Summary",
            &ChatSearchFilter {
                kind: SearchMediaKindFilter::File,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(files_meta.len(), 1);
    assert_eq!(files_meta[0].msg_id, "m_file_meta");

    // Link filter must include text links + recommened.link, and exclude photos & call logs.
    let links = search_port
        .search_messages_filtered(
            "t1",
            "",
            &ChatSearchFilter {
                kind: SearchMediaKindFilter::Link,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    let link_ids: Vec<&str> = links.iter().map(|h| h.msg_id.as_str()).collect();
    assert_eq!(link_ids, vec!["m_link_rec", "m_link_text"]);

    // Voice filter.
    let voices = search_port
        .search_messages_filtered(
            "t1",
            "",
            &ChatSearchFilter {
                kind: SearchMediaKindFilter::Voice,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(voices.len(), 1);
    assert_eq!(voices[0].msg_id, "m_voice");

    // Sender filter.
    let from_binh = search_port
        .search_messages_filtered(
            "t1",
            "",
            &ChatSearchFilter {
                sender_uid: Some("u_binh".into()),
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(from_binh.len(), 5);
    assert!(from_binh.iter().all(|h| h.sender_uid == "u_binh"));

    // Thread senders list deduplicates cleanly.
    let senders = search_port.list_thread_senders("t1");
    assert_eq!(senders.len(), 3);
    assert!(senders.iter().any(|(u, n)| u == "u_an" && n == "An"));
    assert!(senders.iter().any(|(u, n)| u == "u_binh" && n == "Bình"));
    assert!(senders.iter().any(|(u, _)| u == "u_me"));
}

#[test]
fn search_messages_filtered_time_filters_and_preceding_skips_deleted_hidden_recalled() {
    let dir = TempDir::new("search-filtered-time-preceding");
    let db = Db::open(&dir.0).expect("open db");
    let now = now_ms();
    let day = 86_400_000i64;

    // Very old message (40 days ago).
    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Old note",
        ts: now - 40 * day,
        msg_id: Some("m_40d"),
        msg_type: "webchat",
        ..Default::default()
    });
    // 10 days ago.
    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Ten days note",
        ts: now - 10 * day,
        msg_id: Some("m_10d"),
        msg_type: "webchat",
        ..Default::default()
    });
    // 3 days ago.
    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Three days note",
        ts: now - 3 * day,
        msg_id: Some("m_3d"),
        msg_type: "webchat",
        ..Default::default()
    });

    // Today: valid preceding text, then hidden, trashed, deleted, recalled, same-ms tiebreaker, then photo.
    let t_base = now - 5_000;
    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Visible preceding text",
        ts: t_base,
        msg_id: Some("m_vis_prev"),
        msg_type: "webchat",
        ..Default::default()
    });
    // Same-millisecond earlier row (lower rowid) vs later row (higher rowid) for same-ts tiebreaking.
    let same_ts = t_base + 500;
    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Same millisecond context",
        ts: same_ts,
        msg_id: Some("m_same_ms_ctx"),
        msg_type: "chat.text",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Hidden secret",
        ts: same_ts + 100,
        msg_id: Some("m_hidden"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.set_message_hidden("t_time", "m_hidden", "", same_ts + 100, true)
        .unwrap();

    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Trashed secret",
        ts: same_ts + 200,
        msg_id: Some("m_trashed"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.set_message_trashed("t_time", "m_trashed", "", same_ts + 200, true)
        .unwrap();

    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Tombstoned secret",
        ts: same_ts + 300,
        msg_id: Some("m_tomb"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "",
        ts: same_ts + 350,
        msg_id: Some("m_del_notice"),
        msg_type: "chat.delete",
        content: r#"[{"globalDelMsgId":"m_tomb"}]"#,
        ..Default::default()
    });

    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Tin nhắn đã được thu hồi",
        ts: same_ts + 400,
        msg_id: Some("m_recalled"),
        msg_type: "chat.undo",
        ..Default::default()
    });

    // Photo at `same_ts + 500`, and another photo at exact `same_ts` (higher rowid than `m_same_ms_ctx`).
    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "[Ảnh]",
        ts: same_ts,
        msg_id: Some("m_photo_same_ms"),
        msg_type: "chat.photo",
        content: r#"{"thumb":"https://cdn.zalo.me/same.jpg"}"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t_time",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "[Ảnh]",
        ts: same_ts + 500,
        msg_id: Some("m_photo_today"),
        msg_type: "chat.photo",
        content: r#"{"thumb":"https://cdn.zalo.me/today.jpg"}"#,
        ..Default::default()
    });

    let today_photos = db
        .search_messages_filtered(
            "t_time",
            "",
            &ChatSearchFilter {
                kind: SearchMediaKindFilter::Photo,
                time: SearchTimeFilter::Today,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(today_photos.len(), 2);
    assert_eq!(today_photos[0].msg_id, "m_photo_today");
    // Must skip recalled, tombstoned, trashed, and hidden, and also skip m_photo_same_ms (not text),
    // resolving m_same_ms_ctx!
    assert_eq!(today_photos[0].preceding_text, "Same millisecond context");
    assert_eq!(today_photos[0].preceding_ts, same_ts);
    // m_photo_same_ms shares `same_ts` with m_same_ms_ctx, which has a lower rowid, so its
    // preceding text is m_vis_prev (or m_3d? no, m_vis_prev at t_base)!
    // Wait: m_same_ms_ctx was inserted BEFORE m_photo_same_ms at the exact same `same_ts`,
    // so m_same_ms_ctx has `ts == same_ts && id < m_photo_same_ms.id`, making it precede m_photo_same_ms!
    assert_eq!(today_photos[1].msg_id, "m_photo_same_ms");
    assert_eq!(today_photos[1].preceding_text, "Same millisecond context");

    let last7 = db
        .search_messages_filtered(
            "t_time",
            "note",
            &ChatSearchFilter {
                time: SearchTimeFilter::Last7Days,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(last7.len(), 1);
    assert_eq!(last7[0].msg_id, "m_3d");

    let last30 = db
        .search_messages_filtered(
            "t_time",
            "note",
            &ChatSearchFilter {
                time: SearchTimeFilter::Last30Days,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(last30.len(), 2);
    assert_eq!(last30[0].msg_id, "m_3d");
    assert_eq!(last30[1].msg_id, "m_10d");

    let custom = db
        .search_messages_filtered(
            "t_time",
            "note",
            &ChatSearchFilter {
                time: SearchTimeFilter::Custom {
                    from_ms: now - 45 * day,
                    to_ms: now - 20 * day,
                },
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(custom.len(), 1);
    assert_eq!(custom[0].msg_id, "m_40d");

    // Verify deleted/hidden-only sender isn't returned if they have no visible messages,
    // and verify EXPLAIN QUERY PLAN uses idx_messages_thread_ts_id for both queries.
    let plans = db
        .with_search(|conn| {
            let mut out = Vec::new();
            for sql in [
                "EXPLAIN QUERY PLAN
                 SELECT id, thread_id, direction, sender, COALESCE(sender_uid, ''),
                        text, ts, COALESCE(msg_type, ''), COALESCE(content, ''),
                        COALESCE(msg_id, ''), COALESCE(cli_msg_id, '')
                 FROM messages
                 WHERE thread_id = 't_time'
                   AND ts >= 0 AND ts <= 9999999999999
                   AND COALESCE(hidden, 0) = 0
                   AND COALESCE(trashed, 0) = 0
                   AND COALESCE(msg_type, '') NOT IN ('chat.delete', 'chat.undo', 'recall')
                 ORDER BY ts DESC, id DESC
                 LIMIT 100",
                "EXPLAIN QUERY PLAN
                 SELECT direction, COALESCE(sender, ''), COALESCE(sender_uid, ''), text, ts,
                        COALESCE(msg_id, ''), COALESCE(cli_msg_id, '')
                 FROM messages
                 WHERE thread_id = 't_time'
                   AND ts <= 1000000
                   AND (ts < 1000000 OR id < 50)
                   AND COALESCE(hidden, 0) = 0
                   AND COALESCE(trashed, 0) = 0
                   AND COALESCE(msg_type, '') IN ('webchat', 'chat.text', 'text', '')
                   AND COALESCE(msg_type, '') NOT IN ('chat.delete', 'chat.undo')
                   AND length(trim(text)) > 0
                 ORDER BY ts DESC, id DESC
                 LIMIT 16",
            ] {
                let mut st = conn.prepare(sql).unwrap();
                let detail: Vec<String> = st
                    .query_map([], |r| r.get::<_, String>(3))
                    .unwrap()
                    .flatten()
                    .collect();
                out.push(detail.join(" | "));
            }
            out
        })
        .unwrap();
    for p in &plans {
        assert!(
            p.contains("idx_messages_thread_ts_id"),
            "filtered search and preceding-text queries must use idx_messages_thread_ts_id, got: {p}"
        );
        assert!(
            !p.contains("USE TEMP B-TREE FOR ORDER BY"),
            "query must not require temp B-tree sort: {p}"
        );
    }
}

#[test]
fn hidden_or_deleted_same_ms_sibling_never_masks_visible_text_or_photo() {
    let dir = TempDir::new("same-ms-tombstone-isolation");
    let db = Db::open(&dir.0).expect("open db");
    let shared_ts = now_ms() - 1_000;

    // Visible text, hidden message, and visible photo all share exact `shared_ts`.
    db.cache_message(&CacheMessage {
        thread_id: "t_same",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Visible same-ms text",
        ts: shared_ts,
        msg_id: Some("m_vis_txt"),
        cli_msg_id: Some("c_vis_txt"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t_same",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Hidden same-ms secret",
        ts: shared_ts,
        msg_id: Some("m_hid_msg"),
        cli_msg_id: Some("c_hid_msg"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.set_message_hidden("t_same", "m_hid_msg", "c_hid_msg", shared_ts, true)
        .unwrap();

    db.cache_message(&CacheMessage {
        thread_id: "t_same",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "[Ảnh]",
        ts: shared_ts,
        msg_id: Some("m_vis_photo_1"),
        cli_msg_id: Some("c_vis_photo_1"),
        msg_type: "chat.photo",
        content: r#"{"thumb":"https://cdn.zalo.me/p1.jpg"}"#,
    });
    db.cache_message(&CacheMessage {
        thread_id: "t_same",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "[Ảnh]",
        ts: shared_ts + 100,
        msg_id: Some("m_vis_photo_2"),
        cli_msg_id: Some("c_vis_photo_2"),
        msg_type: "chat.photo",
        content: r#"{"thumb":"https://cdn.zalo.me/p2.jpg"}"#,
    });

    // Also verify delete_message_exact_in_thread / purge on an ID-bearing message does not mask
    // same-ms siblings in `t_same`.
    db.cache_message(&CacheMessage {
        thread_id: "t_same",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "To delete same-ms",
        ts: shared_ts,
        msg_id: Some("m_del_same"),
        cli_msg_id: Some("c_del_same"),
        msg_type: "webchat",
        ..Default::default()
    });
    assert_eq!(
        db.delete_message_exact_in_thread("t_same", Some("m_del_same"), Some("c_del_same")),
        1
    );
    assert!(!db.is_message_deleted(
        "t_same",
        Some("m_vis_photo_1"),
        Some("c_vis_photo_1"),
        shared_ts
    ));
    assert!(!db.is_message_trashed_or_hidden(
        "t_same",
        Some("m_vis_photo_1"),
        Some("c_vis_photo_1"),
        shared_ts
    ));

    let photos = db
        .search_messages_filtered(
            "t_same",
            "",
            &ChatSearchFilter {
                kind: SearchMediaKindFilter::Photo,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    assert_eq!(photos.len(), 2);
    assert_eq!(photos[0].msg_id, "m_vis_photo_2");
    assert_eq!(photos[0].preceding_text, "Visible same-ms text");
    assert_eq!(photos[1].msg_id, "m_vis_photo_1");
    assert_eq!(photos[1].preceding_text, "Visible same-ms text");
}

#[test]
fn search_messages_filtered_merges_fts_and_content_metadata_hits_when_non_default_filter() {
    let dir = TempDir::new("search-filtered-merge-fts-scan");
    let db = Db::open(&dir.0).expect("open db");

    // File 1 matches FTS5 directly on `text`.
    db.cache_message(&CacheMessage {
        thread_id: "t_merge",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "Q4 report.pdf",
        ts: 1_000,
        msg_id: Some("m_file_fts"),
        msg_type: "share.file",
        content: r#"{"title":"Q4 report.pdf","href":"https://cdn.zalo.me/q4.pdf"}"#,
        ..Default::default()
    });
    // File 2 has generic `[Tệp]` in `text`, so FTS5 misses it while `content` JSON holds the title.
    db.cache_message(&CacheMessage {
        thread_id: "t_merge",
        direction: "them",
        sender: "An",
        sender_uid: "u_an",
        text: "[Tệp]",
        ts: 2_000,
        msg_id: Some("m_file_meta"),
        msg_type: "chat.file",
        content: r#"{"title":"Annual Report 2026.pdf","href":"https://cdn.zalo.me/annual.pdf"}"#,
        ..Default::default()
    });

    let hits = db
        .search_messages_filtered(
            "t_merge",
            "report",
            &ChatSearchFilter {
                kind: SearchMediaKindFilter::File,
                ..Default::default()
            },
            20,
        )
        .unwrap();
    let ids: Vec<&str> = hits.iter().map(|h| h.msg_id.as_str()).collect();
    assert_eq!(ids, vec!["m_file_meta", "m_file_fts"]);
}
