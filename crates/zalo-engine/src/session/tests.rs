//! Unit tests for session sealing, anti-replay, logout wipe, QR cancellation, and App Lock PINs.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use zalo_protocol::auth::qr::LoggedSession;

use super::qr::activate_qr_session_with_key;
use super::{
    LOGGED_OUT_EPOCH, SESSION_EPOCH_KEY, SealedSessionBundle, SessionFile, SessionService,
    load_and_verify_session_blocking, load_and_verify_session_with_warnings_blocking, read_session,
    sanitize_service_map, sanitize_zpw_ws, seal_session_bundle, session_path, unseal_session_file,
    write_session,
};
use crate::context::EngineContext;

fn unique_temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "zalo-engine-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn session_path_is_inside_data_dir() {
    let dir = PathBuf::from("/tmp/zalo-data");
    assert_eq!(session_path(&dir), dir.join("session.json"));
}

#[test]
fn session_file_roundtrip_preserves_session_keys() {
    let dir = unique_temp_dir("session-test");
    let sess = SessionFile {
        uid: "123".into(),
        encrypted_secrets: None,
        secret_key: Some("plain-fallback".into()),
        imei: Some("imei".into()),
        cookies: "a=b".into(),
        service_map: json!({"chat": ["https://example"]}),
        zpw_ws: vec!["wss://ws".into()],
    };
    write_session(&dir, &sess).unwrap();
    let loaded = read_session(&dir).expect("read back");
    assert_eq!(loaded.uid, "123");
    assert_eq!(loaded.cookies, "a=b");
    assert_eq!(loaded.zpw_ws, vec!["wss://ws".to_string()]);
    let raw = std::fs::read_to_string(session_path(&dir)).unwrap();
    let v: Value = serde_json::from_str(&raw).unwrap();
    assert!(v.get("uid").is_some());
    assert!(v.get("cookies").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_session_returns_none() {
    let dir = unique_temp_dir("session-missing");
    assert!(read_session(&dir).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn write_session_enforces_mode_0600_atomically() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = unique_temp_dir("session-mode0600");
    let sess = SessionFile {
        uid: "u999".into(),
        encrypted_secrets: Some("sealed-payload".into()),
        ..Default::default()
    };
    write_session(&dir, &sess).expect("write_session");
    let md = std::fs::metadata(session_path(&dir)).expect("metadata");
    assert_eq!(md.permissions().mode() & 0o777, 0o600);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sealed_session_bundle_hides_hosts_and_strips_untrusted_urls() {
    let mk = [0x42u8; 32];
    let bundle = SealedSessionBundle {
        secret_key: "sk-secret".into(),
        cookies: "zpw_sek=123".into(),
        service_map: json!({
            "chat": ["https://wpa.chat.zalo.me", "https://evil.example.com"],
            "bad": "http://127.0.0.1:8080/leak"
        }),
        zpw_ws: vec![
            "wss://chat.zalo.me/".into(),
            "ws://chat.zalo.me/".into(),
            "wss://attacker.example/".into(),
        ],
        imei: Some("imei-1".into()),
        session_epoch: "epoch-abc".into(),
        ..Default::default()
    };
    let file = seal_session_bundle(&mk, "10001", &bundle).expect("seal");
    assert!(file.secret_key.is_none());
    assert!(file.cookies.is_empty());
    assert!(file.service_map.is_null());
    assert!(file.zpw_ws.is_empty());

    let (unsealed, is_legacy) = unseal_session_file(&mk, &file).expect("unseal");
    assert!(!is_legacy);
    assert_eq!(unsealed.secret_key, "sk-secret");
    assert_eq!(unsealed.cookies, "zpw_sek=123");
    assert_eq!(unsealed.zpw_ws, vec!["wss://chat.zalo.me/".to_string()]);
    assert_eq!(
        unsealed.service_map["chat"],
        json!(["https://wpa.chat.zalo.me"])
    );
    assert!(unsealed.service_map.get("bad").is_none());
    assert_eq!(
        sanitize_zpw_ws(&["wss://ws.chat.zalo.me".into(), "wss://evil.com".into()]),
        vec!["wss://ws.chat.zalo.me".to_string()]
    );
    assert_eq!(
        sanitize_service_map(json!({"k": "http://wpa.chat.zalo.me"})),
        json!({})
    );
}

#[test]
fn session_epoch_blocks_offline_replay_after_logout_and_rejects_plaintext() {
    let dir = unique_temp_dir("session-replay");
    let ctx = EngineContext::new_headless(dir.clone()).expect("EngineContext");
    let mk = [0x77u8; 32];
    let uid = "3000000001";

    let sess = LoggedSession {
        uid: uid.into(),
        secret_key: "secret-1".into(),
        imei: "imei-1".into(),
        service_map: json!({"chat": ["https://wpa.chat.zalo.me"]}),
        zpw_ws: vec!["wss://chat.zalo.me".into()],
        raw_login_info: Value::Null,
        refresh_token: None,
        session_end_ts: None,
    };
    let ctx_arc = Arc::new(ctx.clone());
    activate_qr_session_with_key(&ctx_arc, &sess, "c=1", &Value::Null, 0, &mk).expect("activate");

    let saved_file = read_session(&dir).expect("saved sealed session");
    // Valid restore works offline with matching epoch.
    let restored = load_and_verify_session_blocking(&dir, &ctx.db, Some(mk));
    assert!(restored.is_some());

    // Simulate logout marking session_epoch = logged_out in zaly.db and deleting session.json.
    ctx.db.set_setting(SESSION_EPOCH_KEY, LOGGED_OUT_EPOCH);
    let _ = std::fs::remove_file(session_path(&dir));

    // Replay pre-logout session.json offline: must be rejected and DB switched to empty.
    write_session(&dir, &saved_file).expect("replay session.json");
    assert!(load_and_verify_session_blocking(&dir, &ctx.db, Some(mk)).is_none());
    assert!(ctx.db.current_owner_uid().is_none());

    // Plaintext secret_key in session.json must also be rejected.
    write_session(
        &dir,
        &SessionFile {
            uid: uid.into(),
            encrypted_secrets: None,
            secret_key: Some("plain-secret".into()),
            cookies: "c=1".into(),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(load_and_verify_session_blocking(&dir, &ctx.db, Some(mk)).is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn empty_epoch_v1_session_is_rejected_when_db_has_active_or_cleared_epoch() {
    let dir = unique_temp_dir("v1-epoch-replay");
    let ctx = Arc::new(EngineContext::new_headless(dir.clone()).expect("EngineContext"));
    let mk = [0x88u8; 32];
    let uid = "3000000099";

    let sess = LoggedSession {
        uid: uid.into(),
        secret_key: "secret-v2".into(),
        imei: "imei-v2".into(),
        service_map: json!({"chat": ["https://wpa.chat.zalo.me"]}),
        zpw_ws: vec!["wss://chat.zalo.me".into()],
        raw_login_info: Value::Null,
        refresh_token: None,
        session_end_ts: None,
    };
    activate_qr_session_with_key(&ctx, &sess, "c=2", &Value::Null, 0, &mk).expect("activate");
    let active_epoch = ctx.db.setting(SESSION_EPOCH_KEY).expect("active v2 epoch");

    // Craft an empty-epoch legacy v1 bundle sealed with the same key.
    let v1_bundle = SealedSessionBundle {
        secret_key: "secret-v1".into(),
        cookies: "c=1".into(),
        service_map: json!({}),
        zpw_ws: vec![],
        imei: Some("imei-v1".into()),
        session_epoch: String::new(),
        ..Default::default()
    };
    let v1_file = seal_session_bundle(&mk, uid, &v1_bundle).expect("seal v1");
    write_session(&dir, &v1_file).expect("write v1 session");

    // Must be rejected because DB already tracks an active v2 epoch (and DB epoch must not change).
    assert!(load_and_verify_session_blocking(&dir, &ctx.db, Some(mk)).is_none());
    assert!(ctx.db.current_owner_uid().is_none());
    ctx.db
        .switch_account_with_master_key(&dir, uid, &mk)
        .expect("reopen account db");
    assert_eq!(ctx.db.setting(SESSION_EPOCH_KEY), Some(active_epoch));

    // Also reject when DB has an empty-string epoch marker (`Some("")`).
    ctx.db.set_setting(SESSION_EPOCH_KEY, "");
    assert!(load_and_verify_session_blocking(&dir, &ctx.db, Some(mk)).is_none());

    // First-time upgrade succeeds ONLY when DB has no `SESSION_EPOCH_KEY` (`None`) at all.
    let fresh_dir = unique_temp_dir("v1-first-upgrade");
    let fresh_ctx = EngineContext::new_headless(fresh_dir.clone()).expect("EngineContext");
    fresh_ctx
        .db
        .switch_account_with_master_key(&fresh_dir, uid, &mk)
        .expect("open fresh account db");
    assert!(fresh_ctx.db.setting(SESSION_EPOCH_KEY).is_none());
    write_session(&fresh_dir, &v1_file).expect("write v1 session");
    let upgraded = load_and_verify_session_blocking(&fresh_dir, &fresh_ctx.db, Some(mk))
        .expect("first-time v1 upgrade should succeed");
    assert!(!upgraded.1.session_epoch.is_empty());
    assert_eq!(
        fresh_ctx.db.setting(SESSION_EPOCH_KEY).as_deref(),
        Some(upgraded.1.session_epoch.as_str())
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&fresh_dir);
}

#[test]
fn qr_activation_aborts_when_cancelled_or_superseded() {
    let dir = unique_temp_dir("qr-cancel");
    let ctx = Arc::new(EngineContext::new_headless(dir.clone()).expect("EngineContext"));
    let mk = [0x55u8; 32];
    let sess = LoggedSession {
        uid: "4000000001".into(),
        secret_key: "sk".into(),
        imei: "im".into(),
        service_map: Value::Null,
        zpw_ws: vec![],
        raw_login_info: Value::Null,
        refresh_token: None,
        session_end_ts: None,
    };

    let gen1 = ctx.next_qr_generation();
    ctx.set_cancel(true);
    let err =
        activate_qr_session_with_key(&ctx, &sess, "c=1", &Value::Null, gen1, &mk).unwrap_err();
    assert!(err.contains("cancelled"));
    assert!(ctx.current_uid().is_none());
    assert!(!session_path(&dir).exists());

    ctx.set_cancel(false);
    let _gen2 = ctx.next_qr_generation();
    let err2 =
        activate_qr_session_with_key(&ctx, &sess, "c=1", &Value::Null, gen1, &mk).unwrap_err();
    assert!(err2.contains("superseded") || err2.contains("cancelled"));
    assert!(!session_path(&dir).exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn try_account_dirs_fail_closed_and_never_fallback_to_root_data_dir() {
    let dir = unique_temp_dir("fail-closed-dir");
    let ctx = EngineContext::new_headless(dir.clone()).expect("EngineContext");

    assert!(ctx.try_account_data_dir().is_err());
    assert!(ctx.try_account_thumbs_dir().is_err());
    assert!(ctx.try_account_files_dir().is_err());
    assert_ne!(ctx.account_data_dir(), dir);
    assert!(ctx.account_data_dir().starts_with(&dir));

    ctx.db
        .switch_account_with_master_key(&dir, "5000000001", &[0x42u8; 32])
        .unwrap();
    assert_eq!(
        ctx.try_account_data_dir().unwrap(),
        dir.join("accounts").join("5000000001")
    );
    assert_eq!(
        ctx.try_account_thumbs_dir().unwrap(),
        dir.join("accounts").join("5000000001").join("thumbs")
    );
    assert_eq!(
        ctx.try_account_files_dir().unwrap(),
        dir.join("accounts").join("5000000001").join("files")
    );
    assert!(ctx.cookieless_http_client().is_ok());
    assert!(ctx.api_http_client().is_ok());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn logout_wipe_removes_account_files_thumbs_and_db_directory() {
    let dir = unique_temp_dir("session-wipe");
    let ctx = Arc::new(EngineContext::new_headless(dir.clone()).expect("EngineContext"));
    let svc = SessionService::new(Arc::clone(&ctx));

    let uid_a = "1000000001";
    let uid_b = "1000000002";
    ctx.db
        .switch_account_with_master_key(&dir, uid_a, &[0x42u8; 32])
        .expect("switch_account uid_a");
    {
        let mut g = EngineContext::lock(&ctx.ctx).unwrap();
        g.uid = Some(uid_a.to_string());
    }
    write_session(
        &dir,
        &SessionFile {
            uid: uid_a.to_string(),
            secret_key: Some("sk".into()),
            cookies: "a=b".into(),
            ..Default::default()
        },
    )
    .expect("write_session");

    let acct_a = ctx.try_account_data_dir().unwrap();
    assert_eq!(acct_a, dir.join("accounts").join(uid_a));
    let files_dir = acct_a.join("files").join("t1");
    let thumbs_dir = acct_a.join("thumbs");
    let rich_dir = acct_a.join("rich_cache");
    std::fs::create_dir_all(&files_dir).unwrap();
    std::fs::create_dir_all(&thumbs_dir).unwrap();
    std::fs::create_dir_all(&rich_dir).unwrap();
    std::fs::write(files_dir.join("sensitive.pdf"), b"secret-doc").unwrap();
    std::fs::write(thumbs_dir.join("photo-orig.bin"), b"secret-img").unwrap();
    std::fs::write(rich_dir.join("zinstant.html"), b"secret-rich").unwrap();
    std::fs::write(acct_a.join("sync.log"), b"log").unwrap();
    std::fs::write(dir.join("group.log"), b"grp").unwrap();
    std::fs::write(dir.join("app.log"), b"app").unwrap();
    std::fs::write(dir.join("media_rotations.json"), b"{}").unwrap();
    std::fs::create_dir_all(dir.join("rich_cache")).unwrap();
    std::fs::write(dir.join("rich_cache").join("item.html"), b"rich").unwrap();
    let paste_dir = std::env::temp_dir().join(format!("zaly-paste-test-{}", std::process::id()));
    std::fs::create_dir_all(&paste_dir).unwrap();
    std::fs::write(paste_dir.join("clip.png"), b"png").unwrap();

    // Seed RAM caches + frames and verify logout clears them all.
    ctx.frames.store_rgb("1v1-peer", 2, 2, vec![1u8; 12]);
    ctx.msg_caches
        .update_thread_msg_cache("t1", &[Default::default()]);

    let acct_b = dir.join("accounts").join(uid_b);
    std::fs::create_dir_all(acct_b.join("files")).unwrap();
    std::fs::write(acct_b.join("files").join("keep.txt"), b"keep").unwrap();

    let gen_before = ctx.current_session_gen();
    svc.logout(true).await.expect("logout(wipe=true)");

    assert!(ctx.current_session_gen() > gen_before);
    assert!(!acct_a.exists());
    assert!(!session_path(&dir).exists());
    assert!(!dir.join("group.log").exists());
    assert!(!dir.join("app.log").exists());
    assert!(!dir.join("media_rotations.json").exists());
    assert!(!dir.join("rich_cache").exists());
    assert!(!paste_dir.exists());
    assert!(ctx.frames.get("1v1-peer").is_none());
    assert!(ctx.msg_caches.get_thread_msg_cache("t1").is_none());
    assert!(acct_b.join("files").join("keep.txt").is_file());

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn app_lock_pin_set_verify_change_lockout_and_fail_closed_clear() {
    let dir = unique_temp_dir("app-lock");
    let ctx = Arc::new(EngineContext::new_headless(dir.clone()).expect("EngineContext"));
    let svc = SessionService::new(Arc::clone(&ctx));

    // Fail-closed when no account DB is active.
    assert!(!svc.has_app_lock_pin());
    assert!(svc.set_app_lock_pin("1234".into()).await.is_err());

    ctx.db
        .switch_account_with_master_key(&dir, "2000000001", &[0x42u8; 32])
        .expect("switch_account");
    assert!(!svc.has_app_lock_pin());
    assert!(svc.set_app_lock_pin("12a4".into()).await.is_err());

    svc.set_app_lock_pin("2468".into()).await.expect("set pin");
    assert!(svc.has_app_lock_pin());
    // Overwriting existing PIN without current PIN must fail.
    assert!(svc.set_app_lock_pin("9999".into()).await.is_err());
    assert!(svc.verify_app_lock_pin("2468".into()).await);
    assert!(!svc.verify_app_lock_pin("0000".into()).await);

    assert!(
        svc.change_app_lock_pin("0000".into(), "1357".into())
            .await
            .is_err()
    );
    svc.change_app_lock_pin("2468".into(), "1357".into())
        .await
        .expect("change pin");
    assert!(!svc.verify_app_lock_pin("2468".into()).await);
    assert!(svc.verify_app_lock_pin("1357".into()).await);

    assert!(svc.clear_app_lock_pin("9999".into()).await.is_err());
    assert!(svc.has_app_lock_pin());

    // Trigger 5 failed attempts -> engine-level persisted lockout blocks even the correct PIN.
    for _ in 0..5 {
        assert!(!svc.verify_app_lock_pin("0000".into()).await);
    }
    let (_, _, attempts, remaining) = svc.app_lock_state();
    assert!(attempts >= 5);
    assert!(remaining > 0);
    assert!(!svc.verify_app_lock_pin("1357".into()).await);
    assert!(svc.clear_app_lock_pin("1357".into()).await.is_err());

    // Reset lockout and clear PIN cleanly.
    svc.set_app_lock_lockout(0, 0);
    svc.clear_app_lock_pin("1357".into())
        .await
        .expect("clear pin");
    assert!(!svc.has_app_lock_pin());
    assert!(!svc.verify_app_lock_pin("1357".into()).await);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn app_lock_supports_4_6_and_8_digit_pins_and_rejects_invalid_lengths() {
    let dir = unique_temp_dir("app-lock-468");
    let ctx = Arc::new(EngineContext::new_headless(dir.clone()).expect("EngineContext"));
    let svc = SessionService::new(Arc::clone(&ctx));
    ctx.db
        .switch_account_with_master_key(&dir, "2000000002", &[0x51u8; 32])
        .expect("switch_account");

    // Reject 3, 5, 7, 9-digit and non-numeric PINs.
    for bad in ["123", "12345", "1234567", "123456789", "12ab56"] {
        assert!(
            svc.set_app_lock_pin(bad.into()).await.is_err(),
            "must reject {bad}"
        );
    }

    // Configure 6-digit PIN -> verify -> change to 8-digit PIN -> verify -> clear.
    svc.set_app_lock_pin("654321".into())
        .await
        .expect("set 6-digit pin");
    assert!(svc.verify_app_lock_pin("654321".into()).await);
    assert!(!svc.verify_app_lock_pin("654320".into()).await);

    svc.change_app_lock_pin("654321".into(), "11223344".into())
        .await
        .expect("change to 8-digit pin");
    assert!(!svc.verify_app_lock_pin("654321".into()).await);
    assert!(svc.verify_app_lock_pin("11223344".into()).await);

    svc.clear_app_lock_pin("11223344".into())
        .await
        .expect("clear 8-digit pin");
    assert!(!svc.has_app_lock_pin());

    // 4-digit PIN still works identically.
    svc.set_app_lock_pin("2580".into())
        .await
        .expect("set 4-digit pin");
    assert!(svc.verify_app_lock_pin("2580".into()).await);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn security_warning_emitted_for_legacy_unencrypted_session_and_logout_wipe_error() {
    let dir = unique_temp_dir("sec-warn");
    let ctx = Arc::new(EngineContext::new_headless(dir.clone()).expect("EngineContext"));
    let svc = SessionService::new(Arc::clone(&ctx));
    let mut rx = ctx.event_bus.take_rx().expect("event rx");

    // 1) Legacy session.json carrying plaintext secret_key is rejected with LegacyUnencryptedSession warning.
    let legacy_plain = SessionFile {
        uid: "3000000001".into(),
        secret_key: Some("plain-secret".into()),
        cookies: "zpw_sek=abc".into(),
        ..Default::default()
    };
    write_session(&dir, &legacy_plain).expect("write legacy session");
    let (loaded, warnings) =
        load_and_verify_session_with_warnings_blocking(&dir, &ctx.db, Some([0x33u8; 32]));
    assert!(loaded.is_none());
    assert!(warnings.iter().any(
        |(kind, _)| *kind == zalo_domain::events::SecurityWarningKind::LegacyUnencryptedSession
    ));

    // 2) Legacy v1 sealed session when master key is unavailable emits LegacyUnencryptedSession warning
    //    if resealing cannot proceed, and logout wipe error emits LogoutWipeIncomplete.
    let _ = std::fs::remove_file(session_path(&dir));
    // Place a directory at `session.json` so `std::fs::remove_file(session.json)` fails on Unix.
    std::fs::create_dir_all(session_path(&dir)).expect("create directory at session.json");
    ctx.db
        .switch_account_with_master_key(&dir, "3000000001", &[0x33u8; 32])
        .expect("switch_account");
    let logout_res = svc.logout(true).await;
    assert!(
        logout_res.is_err(),
        "logout must fail when session.json removal fails"
    );

    let mut saw_wipe_warning = false;
    while let Ok(ev) = rx.try_recv() {
        if let zalo_domain::events::DomainEvent::SecurityWarning { kind, .. } = ev
            && kind == zalo_domain::events::SecurityWarningKind::LogoutWipeIncomplete
        {
            saw_wipe_warning = true;
        }
    }
    assert!(
        saw_wipe_warning,
        "expected SecurityWarning::LogoutWipeIncomplete event"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn qr_needs_refresh_bounds_refreshes_and_prevents_infinite_loop() {
    use super::qr::{QrRefreshDecision, next_qr_refresh_decision};

    let mut count = 0u8;
    assert_eq!(
        next_qr_refresh_decision(&mut count, 3),
        QrRefreshDecision::Refresh
    );
    assert_eq!(count, 1);
    assert_eq!(
        next_qr_refresh_decision(&mut count, 3),
        QrRefreshDecision::Refresh
    );
    assert_eq!(count, 2);
    assert_eq!(
        next_qr_refresh_decision(&mut count, 3),
        QrRefreshDecision::Refresh
    );
    assert_eq!(count, 3);
    assert_eq!(
        next_qr_refresh_decision(&mut count, 3),
        QrRefreshDecision::AbortLimitReached
    );
    assert_eq!(count, 3);
}

#[test]
fn qr_new_qr_rotation_updates_urls_and_stops_at_cap() {
    use zalo_domain::model::auth::QrPhase;
    use zalo_protocol::auth::qr::qr_http_client;
    use zalo_protocol::auth::webqr::WebQrCookieJar;

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("zaly-qr-rot-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = EngineContext::new_headless(dir.clone()).expect("ctx");
    let mut rx = ctx.event_bus.take_rx().expect("event rx");
    let generation = ctx.next_qr_generation();
    let mut args = super::qr::QrPollArgs {
        client: qr_http_client().expect("client"),
        jar: WebQrCookieJar::new(),
        scan_url: "https://id.zalo.me/scan/0".into(),
        confirm_url: "https://id.zalo.me/confirm/0".into(),
        timeout_secs: 90,
        interval_secs: 2,
        generation,
    };
    let mut refresh_count = 0u8;

    for idx in 1..=super::qr::MAX_QR_REFRESHES {
        let res = super::qr::apply_qr_rotation(
            &ctx,
            &mut args,
            &mut refresh_count,
            format!("img_{idx}"),
            format!("https://id.zalo.me/scan/{idx}"),
            format!("https://id.zalo.me/confirm/{idx}"),
        );
        assert!(res.is_ok(), "rotation {idx} must succeed");
        assert_eq!(args.scan_url, format!("https://id.zalo.me/scan/{idx}"));
        assert_eq!(
            args.confirm_url,
            format!("https://id.zalo.me/confirm/{idx}")
        );
        match rx.try_recv().expect("Waiting event") {
            zalo_domain::events::DomainEvent::QrStatus(st) => {
                assert_eq!(st.phase, QrPhase::Waiting);
                assert!(st.refreshed);
                assert_eq!(st.qr_image.as_deref(), Some(format!("img_{idx}").as_str()));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    let overflow = super::qr::apply_qr_rotation(
        &ctx,
        &mut args,
        &mut refresh_count,
        "img_overflow".into(),
        "https://id.zalo.me/scan/99".into(),
        "https://id.zalo.me/confirm/99".into(),
    );
    assert!(
        overflow.is_err(),
        "rotation past MAX_QR_REFRESHES must abort"
    );
    match rx.try_recv().expect("Error event") {
        zalo_domain::events::DomainEvent::QrStatus(st) => {
            assert_eq!(st.phase, QrPhase::Error);
            assert!(st.message.unwrap_or_default().contains("limit"));
        }
        other => panic!("unexpected event: {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}
