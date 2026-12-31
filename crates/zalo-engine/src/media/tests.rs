//! Unit tests for media download/storage, host allowlists, cache keys, and media archive mapping.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use zalo_domain::model::LocalFileRow;
use zalo_storage::CacheMessage;

use super::archive::{media_from_rows, media_from_rows_with_ts};
use super::image_fetch::{
    IMAGE_CACHE_MAX_ENTRIES, IMG_FAIL_MAX_SECS, ImageFetchCache, ImageMemoEntry, ImgHit,
    img_bucket, img_cache_key, img_fail_ttl, img_hit, img_record,
};
use super::*;
use crate::context::EngineContext;

static SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) fn test_ctx(tag: &str) -> (EngineContext, PathBuf) {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "zalo-engine-media-{tag}-{}-{seq}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = EngineContext::new_headless(dir.clone()).expect("EngineContext::new_headless");
    (ctx, dir)
}

#[test]
fn next_available_download_path_increments_on_collision() {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("zalo-dl-dedupe-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let p0 = next_available_download_path(&dir, "baocao.pdf");
    assert_eq!(p0.file_name().unwrap(), "baocao.pdf");
    std::fs::write(&p0, b"v1").unwrap();

    let p1 = next_available_download_path(&dir, "baocao.pdf");
    assert_eq!(p1.file_name().unwrap(), "baocao (1).pdf");
    std::fs::write(&p1, b"v2").unwrap();

    let p2 = next_available_download_path(&dir, "baocao.pdf");
    assert_eq!(p2.file_name().unwrap(), "baocao (2).pdf");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clear_account_storage_removes_only_files_and_keeps_messages() {
    let (ctx, dir) = test_ctx("storage-clear");
    ctx.ctx.lock().unwrap().uid = Some("u100".into());
    ctx.db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "in",
        sender: "Alice",
        sender_uid: "",
        text: "hello",
        ts: 1000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        content: "",
    });
    let svc = MediaService::new(&ctx);
    let fdir = svc.files_dir().join("t1").join("abcdef012345");
    std::fs::create_dir_all(&fdir).unwrap();
    let fpath = fdir.join("baocao.pdf");
    std::fs::write(&fpath, vec![42u8; 2048]).unwrap();
    ctx.db.upsert_local_file(&LocalFileRow {
        file_key: "https://f20.zdn.vn/1/baocao.pdf".into(),
        thread_id: "t1".into(),
        msg_id: "m1".into(),
        kind: "file".into(),
        file_name: "baocao.pdf".into(),
        local_path: fpath.to_string_lossy().into_owned(),
        size_bytes: 2048,
        downloaded_at: 1000,
        last_accessed_at: 1000,
    });

    let sum = svc.storage_summary();
    assert_eq!(sum.files_bytes, 2048);
    assert_eq!(sum.threads.len(), 1);
    assert_eq!(sum.threads[0].thread_id, "t1");

    let (removed, freed) = svc.clear_account_storage(&["t1".into()], "all", false, false);
    assert_eq!(removed, 1);
    assert_eq!(freed, 2048);
    assert!(!fpath.exists());
    assert_eq!(ctx.db.thread_message_count("t1"), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn host_allowlist_only_zalo_cdn() {
    for ok in [
        "zdn.vn",
        "zadn.vn",
        "photo.zdn.vn",
        "a.b.zadn.vn",
        "zalo.me",
        "tt-files-wpa.chat.zalo.me",
        "dlfl.vn",
        "file-stal-13.dlfl.vn",
        "dlmd.me",
        "video-stal-35.dlmd.me",
    ] {
        assert!(photo_host_allowed(ok), "{ok} should be allowed");
    }
    for bad in [
        "evilzdn.vn",
        "zdn.vn.evil.com",
        "zalo.me.evil.com",
        "img.vietqr.io",
        "",
        "cdn.example.com",
    ] {
        assert!(!photo_host_allowed(bad), "{bad} should be rejected");
    }
}

#[test]
fn thumb_width_is_clamped_and_zero_uses_default() {
    assert_eq!(normalize_width(0), DEFAULT_THUMB_WIDTH);
    assert_eq!(normalize_width(1), MIN_THUMB_WIDTH);
    assert_eq!(normalize_width(560), 560);
    assert_eq!(normalize_width(9999), MAX_THUMB_WIDTH);
}

#[test]
fn cache_key_depends_on_url_and_width() {
    assert_eq!(
        cache_key("https://a.zdn.vn/x.jpg", 560),
        cache_key("https://a.zdn.vn/x.jpg", 560)
    );
    assert_ne!(
        cache_key("https://a.zdn.vn/x.jpg", 560),
        cache_key("https://a.zdn.vn/x.jpg", 300)
    );
    assert_ne!(
        cache_key("https://a.zdn.vn/x.jpg", 560),
        cache_key("https://a.zdn.vn/y.jpg", 560)
    );
    assert_ne!(
        cache_key(
            "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=26236&size=130",
            130
        ),
        cache_key(
            "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=26237&size=130",
            130
        )
    );
    assert_eq!(
        cache_key("https://s120-ava-talk.zadn.vn/a.jpg?key=abc&time=111", 96),
        cache_key("https://s120-ava-talk.zadn.vn/a.jpg?key=xyz&time=222", 96)
    );
}

#[test]
fn media_mapping_matches_desktop_shape() {
    let rows = vec![
        (
            "chat.photo".to_string(),
            "[Ảnh]".to_string(),
            r#"{"thumb":"https://a.zdn.vn/t.jpg","href":"https://a.zdn.vn/f.jpg"}"#.to_string(),
        ),
        (
            "chat.photo".to_string(),
            "[Ảnh]".to_string(),
            r#"{"thumb":"https://a.zdn.vn/t.jpg","href":"https://a.zdn.vn/f.jpg"}"#.to_string(),
        ),
        (
            "chat.gif".to_string(),
            "[GIF]".to_string(),
            r#"{"thumb":"https://a.zdn.vn/g.p","href":"https://a.zdn.vn/g.gif"}"#.to_string(),
        ),
        (
            "share.file".to_string(),
            "report.pdf".to_string(),
            r#"{"title":"report.pdf","href":"https://a.zdn.vn/r.pdf","params":"{\"fileSize\":123}"}"#.to_string(),
        ),
        (
            "share.file".to_string(),
            "no-title.bin".to_string(),
            r#"{"href":"https://a.zdn.vn/n.bin"}"#.to_string(),
        ),
        ("chat.text".to_string(), "hi".to_string(), "".to_string()),
    ];
    let archive = media_from_rows(rows);
    assert_eq!(archive.photos.len(), 1);
    assert_eq!(archive.photos[0].url, "https://a.zdn.vn/t.jpg");
    assert_eq!(archive.photos[0].kind, "chat.photo");
    assert_eq!(archive.files.len(), 2);
    assert_eq!(archive.files[0].title, "report.pdf");
    assert_eq!(archive.files[0].size, 123);
    assert_eq!(archive.files[0].ext, "PDF");
    assert_eq!(archive.files[1].title, "no-title.bin");
    assert_eq!(archive.files[1].ext, "BIN");
}

#[test]
fn media_from_rows_with_ts_detects_synced_files_and_links() {
    let dir = std::env::temp_dir().join(format!("zaly-media-sync-test-{}", nonce()));
    let dl = dir.join("downloads");
    std::fs::create_dir_all(&dl).unwrap();
    std::fs::write(dl.join("MR-547-review.md"), b"# review").unwrap();

    let rows = vec![
        (
            "share.file".to_string(),
            "MR-547-review.md".to_string(),
            r#"{"title":"MR-547-review.md","href":"https://f.zdn.vn/a.md","params":"{\"fileSize\":2048}"}"#.to_string(),
            1_700_000_000_000i64,
        ),
        (
            "share.file".to_string(),
            "unsynced.zip".to_string(),
            r#"{"title":"unsynced.zip","href":"https://f.zdn.vn/b.zip"}"#.to_string(),
            1_700_000_001_000i64,
        ),
        (
            "chat.recommended".to_string(),
            "Zaly Docs".to_string(),
            r#"{"title":"Zaly Docs","href":"https://example.com/docs","thumb":"https://example.com/icon.png"}"#.to_string(),
            1_700_000_002_000i64,
        ),
    ];
    let archive = media_from_rows_with_ts(rows, Some(&dir));
    assert_eq!(archive.files.len(), 2);
    assert!(archive.files[0].synced);
    assert_eq!(archive.files[0].ext, "MD");
    assert!(!archive.files[1].synced);
    assert_eq!(archive.links.len(), 1);
    assert_eq!(archive.links[0].host, "example.com");
    assert_eq!(archive.links[0].title, "Zaly Docs");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn media_mapping_ignores_invalid_content_and_empty_urls() {
    let rows = vec![
        (
            "chat.photo".to_string(),
            "[Ảnh]".to_string(),
            "not-json".to_string(),
        ),
        (
            "chat.photo".to_string(),
            "[Ảnh]".to_string(),
            "{}".to_string(),
        ),
        ("share.file".to_string(), "".to_string(), "{}".to_string()),
    ];
    let archive = media_from_rows(rows);
    assert!(archive.photos.is_empty());
    assert!(archive.files.is_empty());
}

#[tokio::test]
async fn thread_media_reads_sqlite_and_scopes_thread() {
    let (ctx, dir) = test_ctx("thread");
    ctx.db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        sender_uid: "",
        text: "[Ảnh]",
        ts: 1_000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "chat.photo",
        content: r#"{"thumb":"https://a.zdn.vn/t.jpg","href":"https://a.zdn.vn/f.jpg"}"#,
    });
    ctx.db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        sender: "",
        sender_uid: "",
        text: "hello",
        ts: 2_000,
        msg_id: None,
        cli_msg_id: None,
        msg_type: "chat.text",
        content: "",
    });
    ctx.db.cache_message(&CacheMessage {
        thread_id: "t2",
        direction: "them",
        sender: "Bình",
        sender_uid: "",
        text: "[Ảnh]",
        ts: 3_000,
        msg_id: Some("m2"),
        cli_msg_id: Some("c2"),
        msg_type: "chat.photo",
        content: r#"{"thumb":"https://a.zdn.vn/other.jpg"}"#,
    });
    let svc = MediaService::new(&ctx);
    let archive = svc.thread_media("t1").await.expect("thread_media");
    assert_eq!(archive.photos.len(), 1);
    assert_eq!(archive.photos[0].url, "https://a.zdn.vn/t.jpg");
    assert!(archive.files.is_empty());
    assert!(svc.thread_media("missing").await.unwrap().photos.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn photo_thumb_rejects_bad_scheme_and_host_before_network() {
    let (ctx, dir) = test_ctx("thumb");
    let svc = MediaService::new(&ctx);
    let e = svc
        .photo_thumb("http://a.zdn.vn/x.jpg", 560)
        .await
        .unwrap_err();
    assert_eq!(e, "only https image downloads are allowed");
    let e = svc
        .photo_thumb("https://evil.example.com/x.jpg", 560)
        .await
        .unwrap_err();
    assert_eq!(e, "invalid image host");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn img_cache_blocks_failed_url_within_ttl() {
    let mut map: HashMap<String, ImageMemoEntry> = HashMap::new();
    let t0 = std::time::Instant::now();
    assert_eq!(img_hit(&map, "u", t0), ImgHit::Miss);
    img_record(&mut map, "u", Some("data:..".into()), t0);
    assert_eq!(
        img_hit(&map, "u", t0),
        ImgHit::Ready(Some("data:..".into()))
    );
    img_record(&mut map, "bad", None, t0);
    assert_eq!(img_hit(&map, "bad", t0), ImgHit::Ready(None));
    assert_eq!(
        img_hit(&map, "bad", t0 + Duration::from_secs(601)),
        ImgHit::Miss
    );
}

#[test]
fn img_memo_negative_cache_backoff_and_reset() {
    let mut map: HashMap<String, ImageMemoEntry> = HashMap::new();
    let url = "https://cdn.zadn.vn/404.png";
    let t0 = std::time::Instant::now();

    img_record(&mut map, url, None, t0);
    assert!(matches!(img_hit(&map, url, t0), ImgHit::Ready(None)));
    assert!(matches!(
        img_hit(&map, url, t0 + Duration::from_secs(599)),
        ImgHit::Ready(None)
    ));
    assert!(matches!(
        img_hit(&map, url, t0 + Duration::from_secs(601)),
        ImgHit::Miss
    ));

    img_record(&mut map, url, None, t0);
    img_record(&mut map, url, None, t0);
    img_record(&mut map, url, None, t0);
    let e = map.get(url).unwrap();
    assert_eq!(e.failures, 4);
    assert_eq!(img_fail_ttl(1), 600);
    assert_eq!(img_fail_ttl(2), 1_200);
    assert_eq!(img_fail_ttl(3), 2_400);
    assert_eq!(img_fail_ttl(4), 3_600);
    assert_eq!(img_fail_ttl(9), IMG_FAIL_MAX_SECS);

    img_record(&mut map, url, Some("data:image/png;base64,x".into()), t0);
    let e = map.get(url).unwrap();
    assert_eq!(e.failures, 0);
    assert!(matches!(
        img_hit(&map, url, t0 + Duration::from_secs(9_999)),
        ImgHit::Ready(_)
    ));
}

#[test]
fn img_bucket_and_cache_key_separate_thumb_from_full() {
    assert_eq!(img_bucket(0), "orig");
    assert_eq!(img_bucket(56), "s");
    assert_eq!(img_bucket(130), "s");
    assert_eq!(img_bucket(560), "s");
    assert_eq!(img_bucket(561), "m");
    assert_eq!(img_bucket(720), "m");
    assert_eq!(img_bucket(960), "m");
    assert_eq!(img_bucket(1080), "m");
    assert_eq!(img_bucket(1400), "l");
    assert_eq!(img_cache_key("https://z/a.jxl", 0), "https://z/a.jxl#orig");
    assert_eq!(img_cache_key("https://z/a.jxl", 560), "https://z/a.jxl#s");
    assert_eq!(img_cache_key("https://z/a.jxl", 960), "https://z/a.jxl#m");
    assert_eq!(img_cache_key("https://z/a.jxl", 1400), "https://z/a.jxl#l");
    assert_ne!(
        img_cache_key("https://z/a.jpg", 720),
        img_cache_key("https://z/a.jpg", 0)
    );
    assert_ne!(
        img_cache_key("https://z/a.jpg", 960),
        img_cache_key("https://z/a.jpg", 0)
    );
    assert_ne!(
        img_cache_key("https://z/a.jpg", 720),
        img_cache_key("https://z/a.jpg", 1600)
    );
    assert_ne!(
        img_cache_key("https://z/a.jxl", 320),
        img_cache_key("https://z/a.jxl", 1400)
    );
    assert_eq!(
        img_cache_key("https://z/a.jxl", 320),
        img_cache_key("https://z/a.jxl", 320)
    );
}

#[tokio::test]
async fn image_data_uri_rejects_invalid_url_before_network() {
    let (ctx, dir) = test_ctx("img-uri");
    let svc = MediaService::new(&ctx);
    assert_eq!(svc.image_data_uri("", 300).await, None);
    assert_eq!(
        svc.image_data_uri("http://insecure.zadn.vn/a.png", 300)
            .await,
        None
    );
    assert_eq!(svc.image_data_uri("javascript:alert(1)", 300).await, None);
    assert_eq!(
        svc.image_data_uri("data:image/png;base64,AAA", 300)
            .await
            .as_deref(),
        Some("data:image/png;base64,AAA")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn img_cache_key_preserves_sticker_eid_and_strips_auth_tokens() {
    let k1 = img_cache_key(
        "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=45678&size=130&sig=abc",
        130,
    );
    let k2 = img_cache_key(
        "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=99999&size=130&sig=xyz",
        130,
    );
    let k1_reauth = img_cache_key(
        "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?size=130&eid=45678&token=newtok",
        130,
    );
    assert_ne!(k1, k2);
    assert_eq!(k1, k1_reauth);
}

#[test]
fn image_cache_is_bounded_at_512() {
    let mut map: HashMap<String, ImageMemoEntry> = HashMap::new();
    let base = std::time::Instant::now();
    for i in 0..(IMAGE_CACHE_MAX_ENTRIES + 120) {
        let key = format!("https://cdn.zadn.vn/img/{i}.png#s");
        let t = base + Duration::from_millis(i as u64);
        img_record(
            &mut map,
            &key,
            Some(format!("zasset://localhost/thumb/{i}.png")),
            t,
        );
        assert!(map.len() <= IMAGE_CACHE_MAX_ENTRIES);
    }
    assert!(!map.contains_key("https://cdn.zadn.vn/img/0.png#s"));
    let newest = format!(
        "https://cdn.zadn.vn/img/{}.png#s",
        IMAGE_CACHE_MAX_ENTRIES + 119
    );
    assert!(map.contains_key(&newest));
}

#[test]
fn img_lock_cleans_up_on_drop_and_preserves_contended_entries() {
    let cache = ImageFetchCache::new();
    let key_single = "test-lock-cleanup:single";
    {
        let _lease = cache.acquire_lock(key_single);
        assert!(cache.locks.lock().unwrap().contains_key(key_single));
    }
    assert!(!cache.locks.lock().unwrap().contains_key(key_single));

    let key_contended = "test-lock-cleanup:contended";
    let lease1 = cache.acquire_lock(key_contended);
    let lease2 = cache.acquire_lock(key_contended);
    assert!(std::sync::Arc::ptr_eq(&lease1.lock, &lease2.lock));
    drop(lease1);
    assert!(cache.locks.lock().unwrap().contains_key(key_contended));
    drop(lease2);
    assert!(!cache.locks.lock().unwrap().contains_key(key_contended));
}

#[test]
fn sanitize_download_name_preserves_real_extension_and_strips_bidi() {
    let long_stem = "a".repeat(220);
    let name = format!("{long_stem}.pdf.exe");
    let clean = sanitize_download_name(&name, "fallback.bin");
    assert!(clean.ends_with(".exe"), "must preserve real ext: {clean}");
    assert!(clean.chars().count() <= 140);

    let rlo = "invoice_\u{202E}fdp.exe";
    let clean_rlo = sanitize_download_name(rlo, "fallback.bin");
    assert!(!clean_rlo.contains('\u{202E}'));
    assert!(clean_rlo.ends_with(".exe"));

    // Preserve brackets and multi-dot stems.
    assert_eq!(
        sanitize_download_name("[Invoice] report.v2.final.pdf", "/x.bin"),
        "[Invoice] report.v2.final.pdf"
    );
    // Long multi-dot bracketed filename truncates only stem while keeping extension.
    let long_bracketed = format!("[Invoice] {}.v2.final.pdf", "b".repeat(150));
    let clean_long = sanitize_download_name(&long_bracketed, "/x.bin");
    assert!(clean_long.starts_with("[Invoice] "));
    assert!(clean_long.ends_with(".pdf"));
    assert!(clean_long.chars().count() <= 120);

    // Numeric date suffix falls back to URL extension when available.
    assert_eq!(
        sanitize_download_name("Report.2026.01", "/files/report.pdf"),
        "Report.2026.01.pdf"
    );

    // Path traversal is blocked.
    let trav = sanitize_download_name("../../secret.pdf", "");
    assert!(!trav.contains(".."));
    assert!(!trav.contains('/'));
    assert!(!trav.contains('\\'));
}

#[test]
fn download_http_404_and_410_map_to_localized_expiry_message() {
    use super::download::map_http_download_error;
    use zalo_domain::i18n::Lang;

    let en_404 = map_http_download_error(
        Lang::En,
        reqwest::StatusCode::NOT_FOUND,
        "media download failed",
    );
    let vi_404 = map_http_download_error(
        Lang::Vi,
        reqwest::StatusCode::NOT_FOUND,
        "media download failed",
    );
    let en_410 =
        map_http_download_error(Lang::En, reqwest::StatusCode::GONE, "image download failed");
    let vi_410 =
        map_http_download_error(Lang::Vi, reqwest::StatusCode::GONE, "image download failed");
    assert!(en_404.contains("HTTP 404/410"));
    assert!(vi_404.contains("HTTP 404/410"));
    assert_eq!(en_404, en_410);
    assert_eq!(vi_404, vi_410);
    assert_ne!(en_404, vi_404);

    let err_500 = map_http_download_error(
        Lang::En,
        reqwest::StatusCode::INTERNAL_SERVER_ERROR,
        "media download failed",
    );
    assert!(err_500.starts_with("media download failed: HTTP 500"));
}

#[test]
fn zasset_filename_and_cookie_host_guards_reject_traversal_and_third_party_hosts() {
    assert!(is_safe_zasset_filename("abc_123.webp"));
    assert!(!is_safe_zasset_filename("../secret.db"));
    assert!(!is_safe_zasset_filename("sub/file.png"));
    assert!(!is_safe_zasset_filename("sub\\file.png"));
    assert!(!is_safe_zasset_filename(".hidden"));

    assert!(is_zalo_cookie_host("chat.zalo.me"));
    assert!(is_zalo_cookie_host("f1.zdn.vn"));
    assert!(is_zalo_cookie_host("s.zadn.vn"));
    assert!(is_zalo_cookie_host("api.zaloapp.com"));
    assert!(!is_zalo_cookie_host("evil-zalo.me"));
    assert!(!is_zalo_cookie_host("zalo.me.attacker.tld"));
    assert!(!is_zalo_cookie_host("127.0.0.1"));
}

#[test]
fn ssrf_public_ip_and_host_syntax_block_internal_ranges() {
    use super::http_pool::{is_public_ip, is_public_url_host_syntax};
    use std::net::IpAddr;

    for blocked in [
        "127.0.0.1",
        "10.0.0.1",
        "172.16.0.1",
        "192.168.1.10",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "::1",
        "fe80::1",
        "fc00::1",
        "::ffff:127.0.0.1",
        "::ffff:169.254.169.254",
    ] {
        let ip: IpAddr = blocked.parse().unwrap();
        assert!(!is_public_ip(ip), "expected non-public IP: {blocked}");
    }
    assert!(is_public_ip("93.184.216.34".parse().unwrap()));
    assert!(is_public_ip(
        "2606:2800:220:1:248:1893:25c8:1946".parse().unwrap()
    ));

    for bad_url in [
        "https://localhost/a",
        "https://printer.local/a",
        "https://db.internal/a",
        "https://127.0.0.1/a",
    ] {
        let parsed = url::Url::parse(bad_url).unwrap();
        assert!(
            !is_public_url_host_syntax(&parsed),
            "expected blocked: {bad_url}"
        );
    }
    let ok_url = url::Url::parse("https://example.com/a").unwrap();
    assert!(is_public_url_host_syntax(&ok_url));
}

#[test]
fn media_from_rows_with_ts_sanitizes_unsafe_file_and_link_urls() {
    let rows = vec![
        (
            "share.file".to_string(),
            String::new(),
            r#"{"title":"bad.pdf","href":"file:///etc/passwd"}"#.to_string(),
            1000i64,
        ),
        (
            "chat.recommended".to_string(),
            String::new(),
            r#"{"title":"Preview","href":"https://example.com/ok","thumb":"javascript:alert(1)"}"#
                .to_string(),
            2000i64,
        ),
        (
            "webchat".to_string(),
            "check https://user:pass@evil.example/a and https://docs.example/page".to_string(),
            String::new(),
            3000i64,
        ),
    ];
    let archive = media_from_rows_with_ts(rows, None);
    assert_eq!(archive.files.len(), 1);
    assert!(archive.files[0].href.is_empty());
    assert_eq!(archive.links.len(), 2);
    assert_eq!(archive.links[0].url, "https://example.com/ok");
    assert!(archive.links[0].thumb.is_empty());
    assert_eq!(archive.links[1].url, "https://docs.example/page");
}

#[test]
fn mdchat_me_and_ssrf_safe_media_redirect_policy() {
    use super::http_pool::media_redirect_allowed;

    for ok in ["mdchat.me", "cdn.mdchat.me", "video-1.mdchat.me"] {
        assert!(is_zalo_cookie_host(ok), "{ok} should be cookie host");
        assert!(photo_host_allowed(ok), "{ok} should be allowed photo host");
    }
    for bad in ["evilmdchat.me", "mdchat.me.evil.com"] {
        assert!(!is_zalo_cookie_host(bad), "{bad} must be rejected");
        assert!(!photo_host_allowed(bad), "{bad} must be rejected");
    }

    let zalo_init = url::Url::parse("https://v1.mdchat.me/video.mp4").unwrap();
    for allowed in [
        "https://f1.zdn.vn/video.mp4",
        "https://cdn.partner-video.example/stream.mp4",
        "https://edge.cdn.example.net:443/stream.mp4",
    ] {
        let tgt = url::Url::parse(allowed).unwrap();
        assert!(media_redirect_allowed(&zalo_init, &tgt), "{allowed}");
    }
    for blocked in [
        "http://cdn.partner-video.example/stream.mp4",
        "https://cdn.partner-video.example:8443/stream.mp4",
        "https://user:pass@cdn.partner-video.example/stream.mp4",
        "https://user@f1.zdn.vn/stream.mp4",
        "https://1.1.1.1/stream.mp4",
        "https://127.0.0.1/stream.mp4",
        "https://10.0.0.5/stream.mp4",
        "https://[::1]/stream.mp4",
        "https://[2606:4700::1]/stream.mp4",
        "https://localhost/stream.mp4",
        "https://sub.localhost/stream.mp4",
        "https://nas.local/stream.mp4",
        "https://db.internal/stream.mp4",
        "https://gw.home.arpa/stream.mp4",
        "https://intranet/stream.mp4",
    ] {
        let tgt = url::Url::parse(blocked).unwrap();
        assert!(!media_redirect_allowed(&zalo_init, &tgt), "{blocked}");
    }
    assert!(
        download_guard::normalize_and_validate_media_url("https://user:pass@f1.zdn.vn/a.jpg")
            .is_err()
    );

    let giphy_init = url::Url::parse("https://media.giphy.com/a.gif").unwrap();
    assert!(media_redirect_allowed(
        &giphy_init,
        &url::Url::parse("https://i.giphy.com/b.gif").unwrap()
    ));
    assert!(!media_redirect_allowed(
        &giphy_init,
        &url::Url::parse("https://cdn.partner-video.example/b.gif").unwrap()
    ));
}

#[test]
fn download_guard_rejects_json_and_text_error_payloads() {
    use super::download_guard::validate_media_payload_not_html;

    for ct in [
        "text/plain",
        "text/plain; charset=utf-8",
        "text/html",
        "application/json",
        "application/problem+json",
    ] {
        assert!(
            validate_media_payload_not_html(Some(ct), b"\xFF\xD8\xFF\xE0").is_err(),
            "{ct}"
        );
    }
    for body in [
        br#"{"error":"expired"}"#.as_slice(),
        b"\xEF\xBB\xBF  { \"status\": 404 }".as_slice(),
        b"{                \"error\":\"late\"}".as_slice(),
        br#"[{"code":410}]"#.as_slice(),
        b"  <html><body>404</body></html>".as_slice(),
    ] {
        assert!(validate_media_payload_not_html(Some("application/octet-stream"), body).is_err());
    }
    assert!(
        validate_media_payload_not_html(Some("image/jpeg"), b"\xFF\xD8\xFF\xE0\x00\x10JFIF")
            .is_ok()
    );
}

#[tokio::test]
async fn stream_download_rejects_truncated_content_length_and_omits_zalo_headers_on_third_party() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured_req = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let captured_srv = std::sync::Arc::clone(&captured_req);
    let server = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut req_buf = [0u8; 2048];
            let n = sock.read(&mut req_buf).await.unwrap_or(0);
            *captured_srv.lock().unwrap() =
                String::from_utf8_lossy(&req_buf[..n]).to_ascii_lowercase();
            let body = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00";
            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: 100\r\nConnection: close\r\n\r\n";
            let _ = sock.write_all(hdr.as_bytes()).await;
            let _ = sock.write_all(body).await;
        }
    });

    let (ctx, dir) = test_ctx("truncated-cl");
    let dest = dir.join("out.mp4");
    let url = format!("http://{addr}/clip.mp4");
    let err = download::save_original_to_dir(&ctx, &url, "clip.mp4", &dir)
        .await
        .expect_err("truncated response must fail");
    assert!(err.contains("truncated"), "unexpected err: {err}");
    assert!(!dest.exists());
    let req_text = captured_req.lock().unwrap().clone();
    assert!(!req_text.contains("cookie:"), "non-cookie host got Cookie");
    assert!(
        !req_text.contains("referer:"),
        "non-cookie host got Zalo Referer"
    );
    let _ = server.await;
    let _ = std::fs::remove_dir_all(&dir);
}

async fn read_http_req(sock: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt as _;
    let mut buf = [0u8; 2048];
    let mut n = 0usize;
    while n < buf.len() {
        match sock.read(&mut buf[n..]).await {
            Ok(0) | Err(_) => break,
            Ok(k) => {
                n += k;
                if buf[..n].windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    String::from_utf8_lossy(&buf[..n]).to_string()
}

#[tokio::test]
async fn photo_thumb_bytes_checked_and_probe_classify_expired_vs_transient() {
    use tokio::io::AsyncWriteExt as _;
    use zalo_domain::model::media::MediaFailureKind;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..7 {
            if let Ok((mut sock, _)) = listener.accept().await {
                let req = read_http_req(&mut sock).await;
                let resp = if req.contains("/404") {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else if req.contains("/json200") {
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 18\r\nConnection: close\r\n\r\n{\"error\":\"gone!!\"}"
                } else if req.contains("/503") {
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else if req.starts_with("HEAD /403ok") {
                    "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else if req.starts_with("HEAD /405ok") {
                    "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                } else {
                    "HTTP/1.1 206 Partial Content\r\nContent-Type: image/jpeg\r\nContent-Length: 1\r\nConnection: close\r\n\r\n0"
                };
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.flush().await;
                let _ = sock.shutdown().await;
            }
        }
    });

    let (ctx, dir) = test_ctx("probe-checked");
    ctx.ctx.lock().unwrap().uid = Some("u100".into());
    let svc = MediaService::new(&ctx);

    for u in [
        "data:image/png;base64,AAA",
        "vietqr://000201010211",
        "file:///tmp/demo.png",
        &format!("http://{addr}/405ok"),
        &format!("http://{addr}/403ok"),
    ] {
        assert!(svc.check_media_available(u).await.is_ok(), "{u}");
    }
    for (p, kind) in [
        ("/404", MediaFailureKind::Expired),
        ("/json200", MediaFailureKind::Expired),
        ("/503", MediaFailureKind::Transient),
    ] {
        let got = svc
            .photo_thumb_bytes_checked(&format!("http://{addr}{p}"), 240)
            .await
            .unwrap_err();
        assert_eq!(got, kind, "{p}");
    }

    let _ = server.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn redirect_loop_strips_zalo_headers_read_bounded_truncation_and_export_cap() {
    use tokio::io::AsyncWriteExt as _;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hop2_req = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let hop2_srv = std::sync::Arc::clone(&hop2_req);
    let server = tokio::spawn(async move {
        for _ in 0..4 {
            if let Ok((mut sock, _)) = listener.accept().await {
                let req = read_http_req(&mut sock).await;
                let low = req.to_ascii_lowercase();
                if low.contains(" /redir") {
                    let hdr = format!(
                        "HTTP/1.1 302 Found\r\nLocation: http://{addr}/target\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                } else if low.contains(" /target") {
                    *hop2_srv.lock().unwrap() = low;
                    let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 4\r\nConnection: close\r\n\r\nPING").await;
                } else if low.contains(" /trunc") {
                    let _ = sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: 50\r\nConnection: close\r\n\r\nSHORT").await;
                } else {
                    let payload = vec![b'A'; 512];
                    let hdr = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 512\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(hdr).await;
                    let _ = sock.write_all(&payload).await;
                }
                let _ = sock.flush().await;
                let _ = sock.shutdown().await;
            }
        }
    });

    let (ctx, dir) = test_ctx("redir-cap");
    let client = ctx.http_pool.media_download().unwrap();
    let redir_url = url::Url::parse(&format!("http://{addr}/redir")).unwrap();
    let resp = download_guard::send_media_with_redirects(
        &ctx,
        &client,
        reqwest::Method::GET,
        &redir_url,
        false,
        true,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        download_guard::read_bounded_response(resp, 1024)
            .await
            .unwrap(),
        b"PING"
    );
    let h2 = hop2_req.lock().unwrap().clone();
    assert!(!h2.contains("referer:") && !h2.contains("cookie:"));

    let trunc_url = url::Url::parse(&format!("http://{addr}/trunc")).unwrap();
    let trunc_resp = download_guard::send_media_with_redirects(
        &ctx,
        &client,
        reqwest::Method::GET,
        &trunc_url,
        false,
        false,
        None,
    )
    .await
    .unwrap();
    let trunc_err = download_guard::read_bounded_response(trunc_resp, 1024)
        .await
        .unwrap_err();
    assert!(trunc_err.contains("truncated"), "{trunc_err}");

    let svc = MediaService::new(&ctx);
    let dest = dir.join("capped.bin");
    let cap_err = svc
        .export_media_to_path_bounded(&format!("http://{addr}/big"), &dest, 256)
        .await
        .unwrap_err();
    assert!(cap_err.contains("exceeds maximum size"), "{cap_err}");
    assert!(!dest.exists());

    let _ = server.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn thread_media_merges_plain_text_links_from_db() {
    let (ctx, dir) = test_ctx("plain-links");
    ctx.db.cache_message(&CacheMessage {
        thread_id: "t_links",
        direction: "them",
        sender: "An",
        sender_uid: "",
        text: "See https://docs.zaly.test/guide for details",
        ts: 2_000,
        msg_id: Some("m_txt"),
        cli_msg_id: Some("c_txt"),
        msg_type: "webchat",
        content: "",
    });
    let svc = MediaService::new(&ctx);
    let archive = svc.thread_media("t_links").await.expect("thread_media");
    assert_eq!(archive.links.len(), 1);
    assert_eq!(archive.links[0].url, "https://docs.zaly.test/guide");
    let _ = std::fs::remove_dir_all(&dir);
}
