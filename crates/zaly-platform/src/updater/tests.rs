use super::*;

#[test]
fn ensure_tls_provider_is_idempotent() {
    ensure_tls_provider();
    ensure_tls_provider();
    assert!(rustls::crypto::CryptoProvider::get_default().is_some());
}

#[test]
fn apply_rejects_system_package() {
    let dir = std::env::temp_dir().join(format!(
        "zaly-upd-syspkg-{}",
        crate::process::random_hex_128().unwrap()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let staged = dir.join("zaly.AppImage");
    std::fs::write(&staged, b"dummy").unwrap();
    let err = apply_and_relaunch(&InstallKind::SystemPackage, &staged, &dir).unwrap_err();
    assert!(err.contains("System package"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn download_rejects_untrusted_url() {
    let dir = std::env::temp_dir().join(format!(
        "zaly-upd-untrusted-{}",
        crate::process::random_hex_128().unwrap()
    ));
    let rel = UpdateRelease {
        version: "9.9.9".into(),
        asset_url: Some("https://evil.example/zaly.AppImage".into()),
        ..Default::default()
    };
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let err = rt
        .block_on(download_and_verify(&rel, &dir, None, |_, _| {}))
        .unwrap_err();
    assert!(err.contains("not permitted"));
    let _ = std::fs::remove_dir_all(&dir);
}

async fn spawn_oneshot_http(response: Vec<u8>) -> String {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let _ = sock.write_all(&response).await;
            let _ = sock.shutdown().await;
        }
    });
    format!("http://{addr}/zaly.AppImage")
}

#[test]
fn verify_payload_rejects_bad_sha256_and_missing_or_invalid_ed25519_signature() {
    use base64::Engine as _;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};

    let payload = b"zaly-signed-payload";
    let size = payload.len() as u64;
    let actual_hex = sha256_hex(payload);

    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pub_b64 = base64::engine::general_purpose::STANDARD.encode(kp.public_key().as_ref());
    let signed_msg = manifest_signing_payload("9.9.9", "linux-x86_64-appimage", size, &actual_hex);
    let valid_sig =
        base64::engine::general_purpose::STANDARD.encode(kp.sign(signed_msg.as_bytes()).as_ref());

    // Mismatched SHA-256
    let bad_sha = UpdateRelease {
        version: "9.9.9".into(),
        platform_key: "linux-x86_64-appimage".into(),
        size_bytes: Some(size),
        sha256: Some("0".repeat(64)),
        signature: Some(valid_sig.clone()),
        ..Default::default()
    };
    let err = verify_payload(&actual_hex, size, &bad_sha, Some(&pub_b64)).unwrap_err();
    assert!(err.contains("SHA-256"));

    // Missing signature when pubkey is provided
    let missing_sig = UpdateRelease {
        version: "9.9.9".into(),
        platform_key: "linux-x86_64-appimage".into(),
        size_bytes: Some(size),
        sha256: Some(actual_hex.clone()),
        signature: None,
        ..Default::default()
    };
    let err = verify_payload(&actual_hex, size, &missing_sig, Some(&pub_b64)).unwrap_err();
    assert!(err.contains("missing mandatory Ed25519 signature"));

    // Invalid signature when pubkey is provided
    let bad_sig_bytes = vec![0xAAu8; 64];
    let bad_sig_b64 = base64::engine::general_purpose::STANDARD.encode(bad_sig_bytes);
    let invalid_sig = UpdateRelease {
        version: "9.9.9".into(),
        platform_key: "linux-x86_64-appimage".into(),
        size_bytes: Some(size),
        sha256: Some(actual_hex.clone()),
        signature: Some(bad_sig_b64),
        ..Default::default()
    };
    let err = verify_payload(&actual_hex, size, &invalid_sig, Some(&pub_b64)).unwrap_err();
    assert!(err.contains("Ed25519 signature verification failed"));

    // Version downgrade / platform swap rejected by domain-separated signature
    let swapped_ver = UpdateRelease {
        version: "10.0.0".into(),
        platform_key: "linux-x86_64-appimage".into(),
        size_bytes: Some(size),
        sha256: Some(actual_hex.clone()),
        signature: Some(valid_sig.clone()),
        ..Default::default()
    };
    assert!(verify_payload(&actual_hex, size, &swapped_ver, Some(&pub_b64)).is_err());

    // Valid SHA-256 + size + bound Ed25519 succeeds
    let valid_rel = UpdateRelease {
        version: "9.9.9".into(),
        platform_key: "linux-x86_64-appimage".into(),
        size_bytes: Some(size),
        sha256: Some(actual_hex.clone()),
        signature: Some(valid_sig),
        ..Default::default()
    };
    assert!(verify_payload(&actual_hex, size, &valid_rel, Some(&pub_b64)).is_ok());
}

#[test]
fn download_and_verify_rejects_oversized_header_oversized_stream_and_bad_checksum() {
    use base64::Engine as _;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};

    let dir = std::env::temp_dir().join(format!(
        "zaly-upd-stream-{}",
        crate::process::random_hex_128().unwrap()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = build_custom_manifest_http_client(Duration::from_secs(5)).unwrap();

    // 1) Oversized Content-Length header (> MAX_UPDATE_BYTES)
    rt.block_on(async {
        let over = MAX_UPDATE_BYTES + 1;
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {over}\r\n\r\n").into_bytes();
        let url = spawn_oneshot_http(resp).await;
        let rel = UpdateRelease {
            version: "9.9.1".into(),
            sha256: Some("a".repeat(64)),
            ..Default::default()
        };
        let err = download_and_verify_with_client(
            &client,
            &url,
            &rel,
            &dir,
            None,
            MAX_UPDATE_BYTES,
            |_, _| {},
        )
        .await
        .unwrap_err();
        assert!(err.contains("exceeds maximum allowed size"), "got: {err}");
    });

    // 2) Oversized streaming payload (chunked without Content-Length)
    rt.block_on(async {
        let body = b"0123456789abcdef";
        let resp = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            body.len(),
            std::str::from_utf8(body).unwrap()
        )
        .into_bytes();
        let url = spawn_oneshot_http(resp).await;
        let rel = UpdateRelease {
            version: "9.9.2".into(),
            sha256: Some(sha256_hex(body)),
            ..Default::default()
        };
        let err = download_and_verify_with_client(&client, &url, &rel, &dir, None, 8, |_, _| {})
            .await
            .unwrap_err();
        assert!(err.contains("exceeded maximum allowed size"), "got: {err}");
        assert!(!dir.join("zaly-9.9.2.part").exists());
    });

    // 3) Mismatched SHA-256 & invalid Ed25519 over HTTP stream
    rt.block_on(async {
        let body = b"real-update-bytes";
        let actual_hex = sha256_hex(body);
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let pub_b64 = base64::engine::general_purpose::STANDARD.encode(kp.public_key().as_ref());

        let resp = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        let mut full = resp.into_bytes();
        full.extend_from_slice(body);

        let url_bad_sha = spawn_oneshot_http(full.clone()).await;
        let rel_bad_sha = UpdateRelease {
            version: "9.9.3".into(),
            sha256: Some("f".repeat(64)),
            ..Default::default()
        };
        let err = download_and_verify_with_client(
            &client,
            &url_bad_sha,
            &rel_bad_sha,
            &dir,
            None,
            MAX_UPDATE_BYTES,
            |_, _| {},
        )
        .await
        .unwrap_err();
        assert!(err.contains("SHA-256"), "got: {err}");

        let url_bad_sig = spawn_oneshot_http(full).await;
        let rel_bad_sig = UpdateRelease {
            version: "9.9.4".into(),
            platform_key: "linux-x86_64-appimage".into(),
            size_bytes: Some(body.len() as u64),
            sha256: Some(actual_hex),
            signature: Some(base64::engine::general_purpose::STANDARD.encode([0u8; 64])),
            ..Default::default()
        };
        let err = download_and_verify_with_client(
            &client,
            &url_bad_sig,
            &rel_bad_sig,
            &dir,
            Some(&pub_b64),
            MAX_UPDATE_BYTES,
            |_, _| {},
        )
        .await
        .unwrap_err();
        assert!(err.contains("Ed25519"), "got: {err}");
    });

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn verify_payload_fails_closed_when_pubkey_missing() {
    let payload = b"unsigned-update";
    let actual_hex = sha256_hex(payload);
    let rel = UpdateRelease {
        version: "9.9.9".into(),
        platform_key: "linux-x86_64-appimage".into(),
        size_bytes: Some(payload.len() as u64),
        sha256: Some(actual_hex.clone()),
        ..Default::default()
    };
    assert!(verify_payload(&actual_hex, payload.len() as u64, &rel, None).is_err());
    assert!(verify_payload(&actual_hex, payload.len() as u64, &rel, Some("   ")).is_err());
}

#[test]
fn verify_staged_file_detects_toctou_tampering() {
    use base64::Engine as _;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair as _};

    let dir = std::env::temp_dir().join(format!(
        "zaly-upd-toctou-{}",
        crate::process::random_hex_128().unwrap()
    ));
    crate::process::harden_data_dir(&dir).unwrap();
    let staged = dir.join("zaly-9.9.9.AppImage");
    let original = b"authentic-signed-appimage";
    fs::write(&staged, original).unwrap();

    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
    let pub_b64 = base64::engine::general_purpose::STANDARD.encode(kp.public_key().as_ref());
    let sha = sha256_hex(original);
    let signed = manifest_signing_payload(
        "9.9.9",
        "linux-x86_64-appimage",
        original.len() as u64,
        &sha,
    );
    let sig_b64 =
        base64::engine::general_purpose::STANDARD.encode(kp.sign(signed.as_bytes()).as_ref());

    let rel = UpdateRelease {
        version: "9.9.9".into(),
        platform_key: "linux-x86_64-appimage".into(),
        size_bytes: Some(original.len() as u64),
        sha256: Some(sha),
        signature: Some(sig_b64),
        ..Default::default()
    };

    assert!(verify_staged_file(&staged, &dir, &rel, Some(&pub_b64)).is_ok());

    // Simulate post-download tampering on disk before relaunch.
    fs::write(&staged, b"tampered-evil-appimage!!").unwrap();
    assert!(verify_staged_file(&staged, &dir, &rel, Some(&pub_b64)).is_err());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn read_bounded_response_text_rejects_oversized_manifest() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = build_custom_manifest_http_client(Duration::from_secs(5)).unwrap();
    rt.block_on(async {
        let big = "a".repeat(2048);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
            big.len(),
            big
        )
        .into_bytes();
        let url = spawn_oneshot_http(resp).await;
        let http_resp = client.get(&url).send().await.unwrap();
        let err = read_bounded_response_text(http_resp, 1024, "manifest")
            .await
            .unwrap_err();
        assert!(err.contains("exceeded maximum allowed size"));
    });
}

#[test]
fn custom_manifest_client_rejects_plain_http_redirect() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = build_custom_manifest_http_client(Duration::from_secs(5)).unwrap();
    rt.block_on(async {
        let resp =
            b"HTTP/1.1 302 Found\r\nLocation: http://evil.example/latest.json\r\n\r\n".to_vec();
        let url = spawn_oneshot_http(resp).await;
        let err = client.get(&url).send().await.unwrap_err();
        assert!(err.to_string().contains("non-HTTPS") || err.is_redirect());
    });
}
