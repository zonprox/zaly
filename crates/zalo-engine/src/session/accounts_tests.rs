//! Unit tests for multi-account `accounts.json` registry, locking, `MAX_MULTI_ACCOUNTS = 3` cap,
//! legacy `session.json` migration, `AddAccountStaging`, and sign-out fallback.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};
use zalo_domain::model::auth::{AccountProfileSummary, AccountProfileTarget, MAX_MULTI_ACCOUNTS};
use zalo_domain::paths::{MASTER_KEY_ENTRY, account_session_path};
use zalo_protocol::auth::qr::LoggedSession;

use super::accounts::{
    account_keyring_entry, list_accounts, migrate_legacy_primary_if_needed, read_accounts_registry,
    register_or_update_account, remove_account, resolve_target_account, session_path_for_account,
    should_delete_keyring_entry_on_logout,
};
use super::qr::{activate_qr_session_with_key, activate_qr_session_with_key_and_entry};
use super::{SessionService, read_session_at, session_path};
use crate::ZaloEngine;
use crate::context::EngineContext;

fn unique_temp_dir(tag: &str) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!(
        "zalo-engine-accts-{tag}-{}-{n}",
        std::process::id(),
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn account_keyring_entry_and_session_paths_are_properly_scoped() {
    let dir = PathBuf::from("/tmp/zalo-test-paths");
    assert_eq!(
        account_keyring_entry("1001", true).unwrap(),
        MASTER_KEY_ENTRY
    );
    assert_eq!(
        account_keyring_entry("2002", false).unwrap(),
        "master_key_v1_2002"
    );
    assert!(account_keyring_entry("../evil", false).is_err());

    assert_eq!(
        session_path_for_account(&dir, "1001", MASTER_KEY_ENTRY).unwrap(),
        dir.join("session.json")
    );
    assert_eq!(
        session_path_for_account(&dir, "2002", "master_key_v1_2002").unwrap(),
        dir.join("accounts").join("2002").join("session.json")
    );
}

#[test]
fn accounts_registry_enforces_max_3_cap_and_concurrent_updates() {
    assert_eq!(MAX_MULTI_ACCOUNTS, 3);
    let dir = unique_temp_dir("cap3");

    // Concurrent threads racing to register 6 distinct UIDs must cap cleanly at 3.
    let mut handles = Vec::new();
    for idx in 1..=6u32 {
        let d = dir.clone();
        handles.push(std::thread::spawn(move || {
            register_or_update_account(
                &d,
                AccountProfileSummary {
                    uid: format!("1000{idx}"),
                    display_name: format!("User {idx}"),
                    avatar: String::new(),
                    keyring_entry: String::new(),
                    last_active_ms: 1000 + i64::from(idx),
                },
                true,
            )
        }));
    }
    let mut ok_count = 0usize;
    let mut err_count = 0usize;
    for h in handles {
        match h.join().unwrap() {
            Ok(_) => ok_count += 1,
            Err(e) => {
                assert!(e.contains("maximum of 3 accounts"), "unexpected err: {e}");
                err_count += 1;
            }
        }
    }
    assert_eq!(ok_count, 3);
    assert_eq!(err_count, 3);
    assert_eq!(list_accounts(&dir).len(), 3);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn legacy_primary_migration_and_sign_out_fallback_to_remaining_account() {
    let dir = unique_temp_dir("legacy-fallback");
    let mk_primary = [0x11u8; 32];
    let mk_second = [0x22u8; 32];

    // 1. Seed a legacy primary account (<data_dir>/session.json) with no accounts.json.
    let ctx_primary = Arc::new(EngineContext::new_headless(dir.clone()).expect("primary ctx"));
    let sess_a = LoggedSession {
        uid: "111001".into(),
        secret_key: "sk-a".into(),
        imei: "imei-a".into(),
        service_map: json!({"chat": ["https://wpa.chat.zalo.me"]}),
        zpw_ws: vec!["wss://chat.zalo.me".into()],
        raw_login_info: Value::Null,
        refresh_token: None,
        session_end_ts: None,
    };
    activate_qr_session_with_key(&ctx_primary, &sess_a, "c=a", &Value::Null, 0, &mk_primary)
        .expect("activate A");
    assert!(session_path(&dir).is_file());

    // Delete accounts.json to simulate pre-multi-account legacy disk layout, then migrate.
    let _ = std::fs::remove_file(zalo_domain::paths::accounts_registry_path(&dir));
    let migrated = migrate_legacy_primary_if_needed(&dir).expect("migrated primary");
    assert_eq!(migrated.uid, "111001");
    assert_eq!(migrated.keyring_entry, MASTER_KEY_ENTRY);
    assert_eq!(
        read_accounts_registry(&dir).primary_uid.as_deref(),
        Some("111001")
    );

    // 2. Boot AddAccountStaging: must skip reading primary <data_dir>/session.json.
    let staging_engine =
        ZaloEngine::new_headless_with_profile(dir.clone(), AccountProfileTarget::AddAccountStaging)
            .expect("staging engine");
    assert!(staging_engine.context().db.current_owner_uid().is_none());
    let staging_status = staging_engine.session().session_status().await;
    assert!(!staging_status.logged_in);

    // 3. Complete QR login for Account B inside AddAccountStaging -> writes accounts/222002/session.json
    //    with master_key_v1_222002, leaving primary <data_dir>/session.json untouched.
    let sess_b = LoggedSession {
        uid: "222002".into(),
        secret_key: "sk-b".into(),
        imei: "imei-b".into(),
        service_map: json!({"chat": ["https://wpa.chat.zalo.me"]}),
        zpw_ws: vec!["wss://chat.zalo.me".into()],
        raw_login_info: Value::Null,
        refresh_token: None,
        session_end_ts: None,
    };
    let entry_b = super::accounts::resolve_keyring_entry_for_login(
        &dir,
        &sess_b.uid,
        staging_engine.profile_target(),
    )
    .expect("entry B");
    assert_eq!(entry_b, "master_key_v1_222002");
    activate_qr_session_with_key_and_entry(
        staging_engine.context(),
        &sess_b,
        "c=b",
        &Value::Null,
        0,
        &mk_second,
        &entry_b,
    )
    .expect("activate B");

    assert!(account_session_path(&dir, "222002").unwrap().is_file());
    assert_eq!(
        read_session_at(&session_path(&dir)).unwrap().uid,
        "111001",
        "secondary login must not overwrite primary <data_dir>/session.json"
    );

    // 4. Signing out Account A removes A from accounts.json and deletes <data_dir>/session.json,
    //    so subsequent PrimaryOrDefault launch automatically selects Account B.
    SessionService::new(Arc::clone(&ctx_primary))
        .logout(false)
        .await
        .expect("logout A");
    assert!(!session_path(&dir).exists());
    assert!(account_session_path(&dir, "222002").unwrap().is_file());

    let next_target = resolve_target_account(&dir, &AccountProfileTarget::PrimaryOrDefault)
        .expect("resolve fallback")
        .expect("remaining account B");
    assert_eq!(next_target.0, "222002");
    assert_eq!(next_target.1, "master_key_v1_222002");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sign_out_protects_shared_master_key_v1_and_deletes_secondary_keyring_only_on_wipe() {
    let dir = unique_temp_dir("keyring-protect");
    register_or_update_account(
        &dir,
        AccountProfileSummary {
            uid: "101".into(),
            display_name: "Primary".into(),
            avatar: String::new(),
            keyring_entry: MASTER_KEY_ENTRY.into(),
            last_active_ms: 10,
        },
        true,
    )
    .unwrap();
    register_or_update_account(
        &dir,
        AccountProfileSummary {
            uid: "102".into(),
            display_name: "Secondary".into(),
            avatar: String::new(),
            keyring_entry: "master_key_v1_102".into(),
            last_active_ms: 20,
        },
        false,
    )
    .unwrap();

    // Primary account using master_key_v1 must never trigger keyring deletion on wipe.
    let out_primary = remove_account(&dir, "101").unwrap();
    assert_eq!(
        out_primary.removed_keyring_entry.as_deref(),
        Some(MASTER_KEY_ENTRY)
    );
    assert!(!should_delete_keyring_entry_on_logout(
        true,
        MASTER_KEY_ENTRY,
        &out_primary
    ));

    // Secondary account using master_key_v1_102 deletes its entry on wipe=true, not on wipe=false.
    let out_sec = remove_account(&dir, "102").unwrap();
    assert_eq!(
        out_sec.removed_keyring_entry.as_deref(),
        Some("master_key_v1_102")
    );
    assert!(!should_delete_keyring_entry_on_logout(
        false,
        "master_key_v1_102",
        &out_sec
    ));
    assert!(should_delete_keyring_entry_on_logout(
        true,
        "master_key_v1_102",
        &out_sec
    ));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn logout_secondary_account_preserves_primary_root_session_json() {
    let dir = unique_temp_dir("sec-logout-preserves-root");
    let mk_primary = [0x31u8; 32];
    let mk_second = [0x32u8; 32];

    let ctx_a = Arc::new(EngineContext::new_headless(dir.clone()).unwrap());
    let sess_a = LoggedSession {
        uid: "501".into(),
        secret_key: "sk-501".into(),
        imei: "im-501".into(),
        service_map: Value::Null,
        zpw_ws: vec![],
        raw_login_info: Value::Null,
        refresh_token: None,
        session_end_ts: None,
    };
    activate_qr_session_with_key(&ctx_a, &sess_a, "c=501", &Value::Null, 0, &mk_primary).unwrap();

    let ctx_b = Arc::new(
        EngineContext::new_headless_with_profile(
            dir.clone(),
            AccountProfileTarget::AddAccountStaging,
        )
        .unwrap(),
    );
    let sess_b = LoggedSession {
        uid: "502".into(),
        secret_key: "sk-502".into(),
        imei: "im-502".into(),
        service_map: Value::Null,
        zpw_ws: vec![],
        raw_login_info: Value::Null,
        refresh_token: None,
        session_end_ts: None,
    };
    activate_qr_session_with_key_and_entry(
        &ctx_b,
        &sess_b,
        "c=502",
        &Value::Null,
        0,
        &mk_second,
        "master_key_v1_502",
    )
    .unwrap();

    SessionService::new(Arc::clone(&ctx_b))
        .logout(true)
        .await
        .expect("logout B");

    assert!(!account_session_path(&dir, "502").unwrap().exists());
    assert!(
        session_path(&dir).is_file(),
        "logging out secondary account must preserve primary <data_dir>/session.json"
    );
    assert_eq!(read_session_at(&session_path(&dir)).unwrap().uid, "501");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn logout_wipe_preserves_root_shell_settings_while_other_accounts_remain() {
    let dir = unique_temp_dir("wipe-preserves-shared-root");
    let mk_primary = [0x41u8; 32];
    let mk_second = [0x42u8; 32];

    let ctx_a = Arc::new(EngineContext::new_headless(dir.clone()).unwrap());
    let sess_a = LoggedSession {
        uid: "601".into(),
        secret_key: "sk-601".into(),
        imei: "im-601".into(),
        service_map: Value::Null,
        zpw_ws: vec![],
        raw_login_info: Value::Null,
        refresh_token: None,
        session_end_ts: None,
    };
    activate_qr_session_with_key(&ctx_a, &sess_a, "c=601", &Value::Null, 0, &mk_primary).unwrap();

    let ctx_b = Arc::new(
        EngineContext::new_headless_with_profile(
            dir.clone(),
            AccountProfileTarget::AddAccountStaging,
        )
        .unwrap(),
    );
    let sess_b = LoggedSession {
        uid: "602".into(),
        secret_key: "sk-602".into(),
        imei: "im-602".into(),
        service_map: Value::Null,
        zpw_ws: vec![],
        raw_login_info: Value::Null,
        refresh_token: None,
        session_end_ts: None,
    };
    activate_qr_session_with_key_and_entry(
        &ctx_b,
        &sess_b,
        "c=602",
        &Value::Null,
        0,
        &mk_second,
        "master_key_v1_602",
    )
    .unwrap();

    // Seed shared root shell-settings.json, root app.log, and root rich_cache.
    let shell_settings = zalo_domain::paths::shell_settings_path(&dir);
    std::fs::write(&shell_settings, r#"{"lang":"en","theme":"dark"}"#).unwrap();
    std::fs::write(dir.join("app.log"), b"shared-log").unwrap();
    std::fs::create_dir_all(dir.join("rich_cache")).unwrap();
    std::fs::write(dir.join("rich_cache").join("item.html"), b"cached").unwrap();

    // Wiping account 602 while account 601 remains must remove 602's dir but keep shared root files.
    SessionService::new(Arc::clone(&ctx_b))
        .logout(true)
        .await
        .expect("logout(wipe=true) for 602");

    assert!(!dir.join("accounts").join("602").exists());
    assert!(
        shell_settings.is_file(),
        "shell-settings.json must survive when another account remains"
    );
    assert!(dir.join("app.log").is_file());
    assert!(dir.join("rich_cache").join("item.html").is_file());

    // Wiping the last remaining account (601) cleans up shared root files as well.
    SessionService::new(Arc::clone(&ctx_a))
        .logout(true)
        .await
        .expect("logout(wipe=true) for 601");

    assert!(!dir.join("accounts").join("601").exists());
    assert!(
        !shell_settings.exists(),
        "shell-settings.json should be cleaned up once no accounts remain"
    );
    assert!(!dir.join("app.log").exists());
    assert!(!dir.join("rich_cache").exists());

    let _ = std::fs::remove_dir_all(&dir);
}
