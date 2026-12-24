//! Additional unit tests for upload planning, voice encoding, filename sanitization, and disk cache fallbacks.

use std::path::Path;
use std::time::Duration;

use serde_json::json;
use zalo_domain::model::{LocalFileRow, UploadKind};

use super::tests::test_ctx;
use super::upload::{
    SentLocalFileLink, SentMediaCacheEntry, cache_sent_media, link_sent_local_file,
    wait_file_done_with_timeout,
};
use super::voice::{parse_wav_mono16, prepare_voice_packets};
use super::*;
use crate::context::EngineContext;

#[tokio::test]
async fn send_file_rejects_missing_file_before_capture_todo() {
    let (ctx, dir) = test_ctx("file");
    let svc = MediaService::new(&ctx);
    let e = svc
        .send_file("t1", "/nonexistent/path/to/x.pdf")
        .await
        .unwrap_err();
    assert!(
        e.contains("failed to read file"),
        "missing file should report read error, got: {e}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn send_file_valid_file_requires_login_before_upload() {
    let (ctx, dir) = test_ctx("file2");
    let svc = MediaService::new(&ctx);
    let p = dir.join("note.pdf");
    std::fs::write(&p, b"hello upload").unwrap();
    let e = svc.send_file("t1", p.to_str().unwrap()).await.unwrap_err();
    assert!(e.contains("not logged in"), "unexpected: {e}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn send_voice_rejects_unsupported_format() {
    let (ctx, dir) = test_ctx("voice");
    let svc = MediaService::new(&ctx);
    let p = dir.join("clip.mp3");
    std::fs::write(&p, b"fake").unwrap();
    let e = svc.send_voice("t1", p.to_str().unwrap()).await.unwrap_err();
    assert!(e.contains(".wav") && e.contains(".opus"), "unexpected: {e}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn kind_detection_by_extension() {
    assert_eq!(kind_of(Path::new("a.JPG")).unwrap(), UploadKind::Image);
    assert_eq!(kind_of(Path::new("a.mp4")).unwrap(), UploadKind::Video);
    assert_eq!(kind_of(Path::new("a.opus")).unwrap(), UploadKind::Voice);
    assert_eq!(kind_of(Path::new("a.pdf")).unwrap(), UploadKind::File);
    assert!(kind_of(Path::new("noext")).is_err());
}

#[test]
fn plan_upload_hashes_chunks_and_limits_size() {
    let dir = std::env::temp_dir().join(format!(
        "zalo-engine-media-plan-{}-{}",
        std::process::id(),
        nonce()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("a.bin");
    let data = vec![7u8; UPLOAD_CHUNK_BYTES + 10];
    std::fs::write(&p, &data).unwrap();
    let plan = plan_upload(&p).expect("plan");
    assert_eq!(plan.kind, UploadKind::File);
    assert_eq!(plan.size, data.len() as u64);
    assert_eq!(plan.chunks, 2);
    assert_eq!(plan.chunk_md5.len(), 2);
    use md5::Digest as _;
    assert_eq!(plan.md5, encode_hex(&md5::Md5::digest(&data)));
    assert!(plan.width.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn plan_upload_rejects_empty_and_oversize() {
    let dir = std::env::temp_dir().join(format!(
        "zalo-engine-media-limits-{}-{}",
        std::process::id(),
        nonce()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let empty = dir.join("e.png");
    std::fs::write(&empty, b"").unwrap();
    assert!(plan_upload(&empty).is_err());
    let big = dir.join("big.jpg");
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(MAX_IMAGE_BYTES + 1).unwrap();
    let e = plan_upload(&big).unwrap_err();
    assert!(e.contains("too large"), "unexpected: {e}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn write_test_wav(path: &Path, rate: u32, samples: &[i16]) {
    let mut v = Vec::new();
    let data_len = (samples.len() * 2) as u32;
    v.extend_from_slice(b"RIFF");
    v.extend_from_slice(&(36 + data_len).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&1u16.to_le_bytes());
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 2).to_le_bytes());
    v.extend_from_slice(&2u16.to_le_bytes());
    v.extend_from_slice(&16u16.to_le_bytes());
    v.extend_from_slice(b"data");
    v.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        v.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, v).unwrap();
}

#[test]
fn wav_to_opus_encodes_16k_mono_frames() {
    let dir = std::env::temp_dir().join(format!(
        "zalo-engine-media-wav-{}-{}",
        std::process::id(),
        nonce()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let samples: Vec<i16> = (0..800)
        .map(|i| ((i as f32 * 0.1).sin() * 20000.0) as i16)
        .collect();
    let p = dir.join("sine.wav");
    write_test_wav(&p, 8000, &samples);
    let packets = prepare_voice_packets(&p).expect("encode");
    assert_eq!(packets.len(), 5);
    assert!(packets.iter().all(|pkt| !pkt.is_empty()));
    let o = dir.join("ready.opus");
    std::fs::write(&o, b"OpusHeadfake").unwrap();
    assert!(prepare_voice_packets(&o).expect("opus").is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wav_parser_rejects_non_wav() {
    assert!(parse_wav_mono16(b"ngan").is_err());
    assert!(prepare_voice_packets(Path::new("x.mp3")).is_err());
}

#[test]
fn sanitize_download_name_produces_safe_filename() {
    assert_eq!(sanitize_download_name("../a:b?c.jpg", ""), "_a_b_c.jpg");
    assert_eq!(
        sanitize_download_name("ảnh hóa học", "/f/chem.png?w=1"),
        "ảnh hóa học.png"
    );
    assert_eq!(sanitize_download_name("tệp", "/f/tệp.exeXXXXXX"), "tệp");
    assert_eq!(
        sanitize_download_name("báo cáo.pdf", "/x/bc.pdf"),
        "báo cáo.pdf"
    );
    assert_eq!(sanitize_download_name("...", ""), "");
    assert_eq!(sanitize_download_name("", ""), "");
    let long = "x".repeat(200);
    let out = sanitize_download_name(&long, "");
    assert_eq!(out.chars().count(), 120);
}

#[test]
fn plan_upload_streaming_md5_matches_exact_chunk_boundaries() {
    let dir = std::env::temp_dir().join(format!(
        "zalo-engine-media-stream-md5-{}-{}",
        std::process::id(),
        nonce()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("exact2mb.bin");
    let data: Vec<u8> = (0..UPLOAD_CHUNK_BYTES).map(|i| (i % 251) as u8).collect();
    std::fs::write(&p, &data).unwrap();
    let plan = plan_upload(&p).expect("plan exact chunk");
    assert_eq!(plan.chunks, 1);
    assert_eq!(plan.chunk_md5.len(), 1);
    use md5::Digest as _;
    let expected = encode_hex(&md5::Md5::digest(&data));
    assert_eq!(plan.md5, expected);
    assert_eq!(plan.chunk_md5[0], expected);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn wait_file_done_cleans_waiter_on_timeout_and_cancel() {
    let (ctx, dir) = test_ctx("waiter");

    let res = wait_file_done_with_timeout(&ctx, "fid_timeout", Duration::from_millis(10)).await;
    assert!(res.is_none());
    assert!(
        !EngineContext::lock(&ctx.upload_waiters)
            .unwrap()
            .contains_key("fid_timeout")
    );

    {
        use std::future::Future;
        let fut = wait_file_done_with_timeout(&ctx, "fid_cancel", Duration::from_secs(30));
        let mut fut = std::pin::pin!(fut);
        std::future::poll_fn(|cx| {
            let _ = fut.as_mut().poll(cx);
            std::task::Poll::Ready(())
        })
        .await;
        assert!(
            EngineContext::lock(&ctx.upload_waiters)
                .unwrap()
                .contains_key("fid_cancel")
        );
    }
    assert!(
        !EngineContext::lock(&ctx.upload_waiters)
            .unwrap()
            .contains_key("fid_cancel")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cache_key_uses_deterministic_sha256_and_reads_legacy_fallback() {
    let (ctx, dir) = test_ctx("sha256-fallback");
    ctx.ctx.lock().unwrap().uid = Some("u_sha".into());
    let url = "https://photo.zdn.vn/abc/test.jpg?key=dynamic1&sig=dynamic2";
    let sha_k = cache_key(url, 0);
    assert_eq!(sha_k.len(), 24);

    let legacy_k = legacy_cache_key(url, 0);
    let thumbs = ctx.try_account_thumbs_dir().unwrap();
    std::fs::create_dir_all(&thumbs).unwrap();
    let legacy_file = thumbs.join(format!("{legacy_k}-orig.bin"));
    std::fs::write(&legacy_file, b"\xFF\xD8\xFF\xE0legacy-jpeg-bytes").unwrap();

    let svc = MediaService::new(&ctx);
    let got = svc.photo_raw(url).await.expect("fallback legacy cache hit");
    assert_eq!(got, b"\xFF\xD8\xFF\xE0legacy-jpeg-bytes");
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn export_media_to_path_preserves_managed_local_file_entry() {
    let (ctx, dir) = test_ctx("save-as-preserve");
    ctx.ctx.lock().unwrap().uid = Some("u_exp".into());
    let url = "https://f20.zdn.vn/files/baocao-quy4.pdf?key=tmp123";
    let fk = media_file_key(url);

    let svc = MediaService::new(&ctx);
    let managed_dir = svc.files_dir().join("t1").join(short_key_hash(&fk));
    std::fs::create_dir_all(&managed_dir).unwrap();
    let managed_path = managed_dir.join("baocao-quy4.pdf");
    std::fs::write(&managed_path, b"PDF-MANAGED-CONTENT").unwrap();
    let managed_str = managed_path.to_string_lossy().into_owned();

    ctx.db.upsert_local_file(&LocalFileRow {
        file_key: fk.clone(),
        thread_id: "t1".into(),
        msg_id: "m100".into(),
        kind: "file".into(),
        file_name: "baocao-quy4.pdf".into(),
        local_path: managed_str.clone(),
        size_bytes: 19,
        downloaded_at: 1000,
        last_accessed_at: 1000,
    });

    let external_dest = dir.join("external-downloads").join("exported-copy.pdf");
    let out = svc
        .export_media_to_path("t1", url, &external_dest)
        .await
        .expect("export_media_to_path");
    assert_eq!(out, external_dest);
    assert_eq!(
        std::fs::read(&external_dest).unwrap(),
        b"PDF-MANAGED-CONTENT"
    );

    let row = ctx.db.lookup_local_file(&fk).expect("managed row kept");
    assert_eq!(row.local_path, managed_str);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sent_file_links_local_source_and_preserves_filename_and_me_uid() {
    let (ctx, dir) = test_ctx("sent-file-link");
    ctx.db
        .switch_account_with_master_key(&dir, "1000555", &[0x42u8; 32])
        .expect("switch_account");
    ctx.ctx.lock().unwrap().uid = Some("1000555".into());

    let src_file = dir.join("HopDong2026.pdf");
    std::fs::write(&src_file, b"CONTRACT-DATA-2026").unwrap();
    let cdn_url = "https://tt-files-wpa.chat.zalo.me/async/HopDong2026.pdf?sig=xyz";
    let resp = json!({"error_code": 0, "data": {"msgId": "99887766"}});

    link_sent_local_file(
        &ctx,
        SentLocalFileLink {
            thread_id: "t_partner",
            source_path: &src_file,
            file_name: "HopDong2026.pdf",
            file_size: 18,
            ext: "pdf",
            upload_kind: UploadKind::File,
            file_url: cdn_url,
            cli_msg_id: "1700000123",
            resp: &resp,
        },
    );
    cache_sent_media(
        &ctx,
        SentMediaCacheEntry {
            thread_id: "t_partner",
            msg_type: "share.file",
            cli_msg_id: "1700000123",
            content: json!({
                "href": cdn_url,
                "title": "HopDong2026.pdf",
            }),
            resp: &resp,
        },
    );

    let svc = MediaService::new(&ctx);
    let linked = svc
        .saved_file("HopDong2026.pdf", cdn_url)
        .expect("should immediately link local source path");
    assert!(Path::new(&linked).is_file());

    let hist = ctx
        .db
        .history("t_partner", None, None, 10)
        .expect("history");
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].text, "HopDong2026.pdf");
    assert_eq!(hist[0].sender_uid, "1000555");

    let conv = ctx
        .db
        .conversations()
        .into_iter()
        .find(|c| c.id == "t_partner")
        .expect("conversation row");
    assert_eq!(conv.last_text, "HopDong2026.pdf");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sanitize_download_name_blocks_traversal_and_windows_reserved_names() {
    assert_eq!(
        sanitize_download_name("../../etc/passwd", ""),
        "____etc_passwd"
    );
    assert_eq!(sanitize_download_name("CON.txt", ""), "_CON.txt");
    assert_eq!(
        sanitize_download_name("nul", "https://cdn.example/a.pdf"),
        "_nul.pdf"
    );
    assert_eq!(sanitize_download_name("com1.pdf", ""), "_com1.pdf");
    assert_eq!(
        sanitize_download_name("bao cao, 2026.pdf", ""),
        "bao cao, 2026.pdf"
    );
}

#[test]
fn sanitize_download_name_caps_utf8_bytes_for_filesystem_limits() {
    let long_vi = format!("{}.pdf", "ệ".repeat(120));
    let safe = sanitize_download_name(&long_vi, "");
    assert!(safe.ends_with(".pdf"), "expected .pdf suffix, got {safe}");
    assert!(
        safe.len() <= 255,
        "sanitized filename exceeds 255-byte filesystem limit ({} bytes): {safe}",
        safe.len()
    );
}

#[test]
fn image_dims_parses_png_and_webp_headers() {
    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        v.extend([0, 0, 0, 13]);
        v.extend(b"IHDR");
        v.extend(w.to_be_bytes());
        v.extend(h.to_be_bytes());
        v.extend([8, 6, 0, 0, 0]);
        v
    }
    fn webp_vp8x_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut v = Vec::from(b"RIFF\x00\x00\x00\x00WEBPVP8X".as_slice());
        v.extend([10, 0, 0, 0]);
        v.extend([0, 0, 0, 0]);
        let wm1 = (w - 1).to_le_bytes();
        let hm1 = (h - 1).to_le_bytes();
        v.extend([wm1[0], wm1[1], wm1[2], hm1[0], hm1[1], hm1[2]]);
        v
    }
    fn webp_vp8l_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut v = Vec::from(b"RIFF\x00\x00\x00\x00WEBPVP8L".as_slice());
        v.extend([10, 0, 0, 0]);
        v.push(0x2f);
        let bits = (w - 1) | ((h - 1) << 14);
        v.extend(bits.to_le_bytes());
        v
    }
    assert_eq!(image_dims(&png_bytes(3264, 2624)), Some((3264, 2624)));
    assert_eq!(image_dims(&webp_vp8x_bytes(683, 549)), Some((683, 549)));
    assert_eq!(image_dims(&webp_vp8l_bytes(683, 549)), Some((683, 549)));
    assert_eq!(image_dims(b"not an image"), None);
    assert_eq!(image_dims(&[]), None);
}

#[test]
fn multipart_chunk_escapes_crlf_quotes_and_backslashes_in_filename() {
    let body = super::upload::multipart_chunk(
        "bnd",
        "chunkContent",
        "evil\"\r\nX-Inject: 1\\path.bin",
        b"hi",
    );
    let head = String::from_utf8_lossy(&body);
    assert!(!head.lines().any(|l| l.starts_with("X-Inject:")));
    assert!(head.contains("filename=\"evil\\\"X-Inject: 1\\\\path.bin\""));
}

#[test]
fn parse_wav_mono16_rejects_out_of_range_sample_rates() {
    fn minimal_wav(sr: u32) -> Vec<u8> {
        let mut w = Vec::new();
        w.extend_from_slice(b"RIFF");
        w.extend_from_slice(&38u32.to_le_bytes());
        w.extend_from_slice(b"WAVE");
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&16u32.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&1u16.to_le_bytes());
        w.extend_from_slice(&sr.to_le_bytes());
        w.extend_from_slice(&(sr * 2).to_le_bytes());
        w.extend_from_slice(&2u16.to_le_bytes());
        w.extend_from_slice(&16u16.to_le_bytes());
        w.extend_from_slice(b"data");
        w.extend_from_slice(&2u32.to_le_bytes());
        w.extend_from_slice(&[0u8, 0u8]);
        w
    }
    assert!(parse_wav_mono16(&minimal_wav(4000)).is_err());
    assert!(parse_wav_mono16(&minimal_wav(384_000)).is_err());
    assert!(parse_wav_mono16(&minimal_wav(16_000)).is_ok());
}

#[test]
fn download_validates_https_upgrades_zalo_cdn_and_rejects_html_error_pages() {
    use super::download::{normalize_and_validate_media_url, validate_media_payload_not_html};

    assert!(normalize_and_validate_media_url("http://evil.example.com/video.mp4").is_err());
    assert!(normalize_and_validate_media_url("ftp://f10-zpg-r.zadn.vn/a.jpg").is_err());
    let upgraded = normalize_and_validate_media_url("http://f10-zpg-r.zadn.vn/a.jpg")
        .expect("trusted Zalo CDN upgrades http -> https");
    assert_eq!(upgraded.scheme(), "https");
    let loopback = normalize_and_validate_media_url("http://127.0.0.1:8080/test.mp4")
        .expect("loopback http allowed in tests");
    assert_eq!(loopback.scheme(), "http");

    assert!(validate_media_payload_not_html(Some("text/html; charset=utf-8"), b"ok").is_err());
    assert!(validate_media_payload_not_html(None, b"<!DOCTYPE html><html>404</html>").is_err());
    assert!(
        validate_media_payload_not_html(None, b"\xEF\xBB\xBF  <html><body>502</body></html>")
            .is_err()
    );
    assert!(
        validate_media_payload_not_html(Some("video/mp4"), b"\x00\x00\x00\x18ftypmp42").is_ok()
    );
}

#[tokio::test]
async fn stream_download_rejects_cdn_html_error_page_without_writing_file() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let body = "<!doctype html><html><body>502 Bad Gateway</body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("zaly-dl-html-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = EngineContext::new_headless(dir.clone()).expect("ctx");
    let dest_dir = dir.join("out");
    let url = format!("http://{addr}/clip.mp4");
    let err = super::download::save_original_to_dir(&ctx, &url, "clip.mp4", &dest_dir)
        .await
        .expect_err("must reject HTML error payload masquerading as video/mp4");
    assert!(err.contains("HTML error page"), "unexpected err: {err}");
    assert!(
        !dest_dir.join("clip.mp4").exists(),
        "corrupt HTML must not be saved"
    );

    let _ = server.await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn storage_summary_batches_symlink_metadata_across_many_files() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("zaly-sgc-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = EngineContext::new_headless(dir.clone()).expect("ctx");
    ctx.db
        .switch_account_with_master_key(&dir, "4000000001", &[0x66u8; 32])
        .expect("switch");
    let files_dir = ctx.try_account_files_dir().unwrap().join("t_batch");
    std::fs::create_dir_all(&files_dir).unwrap();
    for i in 0..24 {
        let p = files_dir.join(format!("img_{i}.jpg"));
        std::fs::write(&p, vec![b'a'; 100]).unwrap();
        ctx.db.upsert_local_file(&zalo_domain::model::LocalFileRow {
            file_key: format!("fk_{i}"),
            thread_id: "t_batch".into(),
            msg_id: format!("m_{i}"),
            kind: "image".into(),
            file_name: format!("img_{i}.jpg"),
            local_path: p.to_string_lossy().into_owned(),
            size_bytes: 100,
            downloaded_at: 1_000 + i,
            last_accessed_at: 1_000 + i,
        });
    }
    let summary = super::storage_gc::storage_summary(&ctx);
    assert_eq!(summary.files_count, 24);
    assert_eq!(summary.files_bytes, 2_400);
    assert_eq!(summary.threads.len(), 1);
    assert_eq!(summary.threads[0].image_count, 24);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stream_download_rejects_trickled_chunked_html_error_page() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut req_buf = [0u8; 1024];
            let _ = sock.read(&mut req_buf).await;
            let header = "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            let _ = sock.write_all(header.as_bytes()).await;
            let _ = sock.flush().await;
            let chunks: &[&[u8]] = &[
                b"\xEF\xBB",
                b"\xBF ",
                b"<",
                b"!",
                b"DOC",
                b"TYPE ",
                b"html><html><body>504 Gateway Timeout</body></html>",
            ];
            for part in chunks {
                let frame = format!("{:x}\r\n", part.len());
                let _ = sock.write_all(frame.as_bytes()).await;
                let _ = sock.write_all(part).await;
                let _ = sock.write_all(b"\r\n").await;
                let _ = sock.flush().await;
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let _ = sock.write_all(b"0\r\n\r\n").await;
        }
    });

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("zaly-dl-trickle-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = EngineContext::new_headless(dir.clone()).expect("ctx");
    let dest_dir = dir.join("out");
    let url = format!("http://{addr}/trickle.mp4");
    let err = super::download::save_original_to_dir(&ctx, &url, "trickle.mp4", &dest_dir)
        .await
        .expect_err("must reject trickled BOM+HTML chunks");
    assert!(err.contains("HTML error page"), "unexpected err: {err}");
    assert!(!dest_dir.join("trickle.mp4").exists());

    // image_data_uri rejects non-HTTPS non-Zalo-CDN URLs cleanly via normalize_and_validate_media_url
    assert!(
        super::download::image_data_uri(&ctx, "http://evil.example.com/a.jpg", 120)
            .await
            .is_none()
    );

    let _ = server.await;
    let _ = std::fs::remove_dir_all(&dir);
}
