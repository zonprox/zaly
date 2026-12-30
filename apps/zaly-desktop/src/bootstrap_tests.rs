use std::collections::BTreeMap;

use zalo_domain::model::settings::StartupWindowPlan;

use super::{
    clamp_chat_window_geometry, clamp_saved_window_rect, hz_from_refresh_secs,
    rebind_instance_guard_for_profile, resolve_startup_primary_uid, select_main_window_plan,
    should_start_minimized, should_use_saved_chat_position,
};
use crate::cli::CliOptions;

fn sample_boot_plan(has_saved_session: bool) -> StartupWindowPlan {
    let (inner_w, inner_h, min_w, min_h) = if has_saved_session {
        (1180.0, 780.0, 420.0, 420.0)
    } else {
        (400.0, 640.0, 340.0, 500.0)
    };
    StartupWindowPlan {
        has_saved_session,
        inner_w,
        inner_h,
        min_w,
        min_h,
        maximized: false,
        bg_rgba: (7, 10, 16, 255),
    }
}

#[test]
fn hz_from_refresh_secs_clamps_valid_rates_and_rejects_invalid() {
    for (secs, exp) in [
        (1.0 / 60.0, Some(60)),
        (1.0 / 120.0, Some(120)),
        (1.0 / 144.0, Some(144)),
        (1.0 / 10.0, Some(30)),
        (1.0 / 1000.0, Some(500)),
        (0.0, None),
        (-0.016, None),
        (f64::NAN, None),
    ] {
        assert_eq!(hz_from_refresh_secs(secs), exp);
    }
}

#[test]
fn clamp_chat_window_geometry_rejects_login_and_tiny_sizes_and_keeps_chat_bounds() {
    for (w, h, s) in [
        (400.0, 640.0, 1.0),
        (400.0, 640.0, 2.0),
        (419.0, 500.0, 1.0),
    ] {
        assert!(clamp_chat_window_geometry(50.0, 50.0, w, h, s, false).is_none());
    }
    assert!(clamp_chat_window_geometry(f64::NAN, 50.0, 900.0, 700.0, 1.0, false).is_none());
    assert_eq!(
        clamp_chat_window_geometry(120.0, 80.0, 460.0, 620.0, 1.5, false),
        Some((120.0, 80.0, 460.0, 620.0, 1.5, false))
    );
    assert_eq!(
        clamp_chat_window_geometry(100.0, 40.0, 1280.0, 800.0, 0.0, true),
        Some((100.0, 40.0, 1280.0, 800.0, 1.0, true))
    );
    assert_eq!(
        clamp_chat_window_geometry(100.0, 80.0, 420.0, 420.0, 1.11, false),
        Some((100.0, 80.0, 420.0, 420.0, 1.11, false))
    );
}

#[test]
fn should_use_saved_chat_position_validates_against_monitor_rects() {
    let fhd = [(0, 0, 1920, 1080)];
    let uhd = [(0, 0, 3840, 2160)];
    let check = |x: f64, y: f64, w: f64, h: f64, mons: &[(i32, i32, i32, i32)]| {
        should_use_saved_chat_position(Some((x, y)), w, h, mons)
    };
    assert_eq!(check(140.0, 90.0, 960.0, 720.0, &fhd), Some((140.0, 90.0)));
    assert_eq!(check(2400.0, 90.0, 960.0, 720.0, &fhd), None);
    assert_eq!(check(-500.0, 100.0, 420.0, 420.0, &fhd), None);
    assert_eq!(
        check(1420.0, 100.0, 500.0, 780.0, &fhd),
        Some((1420.0, 100.0))
    );
    assert_eq!(
        check(2660.0, 100.0, 1180.0, 780.0, &uhd),
        Some((2660.0, 100.0))
    );
    assert_eq!(check(f64::INFINITY, 90.0, 960.0, 720.0, &fhd), None);
    assert_eq!(
        should_use_saved_chat_position(None, 960.0, 720.0, &fhd),
        None
    );
}

#[test]
fn select_main_window_plan_separates_login_from_chat_bounds() {
    let saved = (Some((180.0, 100.0)), 960.0, 720.0, false);
    let no_sess = sample_boot_plan(false);
    let with_sess = sample_boot_plan(true);
    let login = (None, 400.0, 640.0, false, 340.0, 500.0);
    let chat = (Some((180.0, 100.0)), 960.0, 720.0, false, 420.0, 420.0);
    assert_eq!(select_main_window_plan(false, true, &no_sess, saved), login);
    assert_eq!(
        select_main_window_plan(false, true, &with_sess, saved),
        chat
    );
    assert_eq!(select_main_window_plan(true, false, &no_sess, saved), chat);
    assert_eq!(
        select_main_window_plan(false, false, &with_sess, saved),
        login
    );
}

#[test]
fn should_start_minimized_respects_autostart_setting_cli_and_headless_self_test() {
    let empty = BTreeMap::new();
    // Manual launch never starts minimized even when shell_start_minimized=true.
    let manual = CliOptions::from_args_and_map(["zaly"], &empty, None);
    assert!(!should_start_minimized(false, &manual));
    assert!(!should_start_minimized(true, &manual));

    // Autostart launch honors shell_start_minimized.
    let autostart = CliOptions::from_args_and_map(["zaly", "--autostart"], &empty, None);
    assert!(!should_start_minimized(false, &autostart));
    assert!(should_start_minimized(true, &autostart));

    // Explicit --minimized override still starts minimized.
    let minimized = CliOptions::from_args_and_map(["zaly", "--minimized"], &empty, None);
    assert!(should_start_minimized(false, &minimized));
    assert!(should_start_minimized(true, &minimized));

    // Headless self-test never starts minimized.
    let headless_self = CliOptions::from_args_and_map(
        [
            "zaly",
            "--autostart",
            "--minimized",
            "--self-test",
            "--headless",
        ],
        &empty,
        None,
    );
    assert!(!should_start_minimized(true, &headless_self));
}

#[test]
fn clamp_saved_window_rect_reanchors_when_secondary_monitor_unplugged() {
    let primary = [(0, 0, 1920, 1080)];
    let (x, y, w, h) =
        clamp_saved_window_rect(Some((2500.0, 140.0)), 1180.0, 780.0, 420.0, 420.0, &primary)
            .unwrap();
    assert!(x >= 0.0 && x + w <= 1920.0);
    assert!(y >= 0.0 && y + h <= 1080.0);
    assert_eq!((w, h), (1180.0, 780.0));

    // Oversized window clamps to primary monitor dimensions.
    let (ox, oy, ow, oh) =
        clamp_saved_window_rect(Some((100.0, 100.0)), 2560.0, 1440.0, 420.0, 420.0, &primary)
            .unwrap();
    assert_eq!((ox, oy, ow, oh), (0.0, 0.0, 1920.0, 1080.0));
}

#[test]
fn resolve_startup_primary_uid_and_rebind_deduplicate_primary_account_locks() {
    let dir = std::env::temp_dir().join(format!(
        "zaly-boot-rebind-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let acc_p = zalo_domain::paths::account_dir(&dir, "u_primary").unwrap();
    std::fs::create_dir_all(&acc_p).unwrap();
    std::fs::write(
        zalo_domain::paths::account_session_path(&dir, "u_primary").unwrap(),
        r#"{"uid":"u_primary","cookies":"c=1"}"#,
    )
    .unwrap();
    std::fs::write(
        zalo_domain::paths::accounts_registry_path(&dir),
        r#"{"primary_uid":"u_primary","accounts":[{"uid":"u_primary","display_name":"P","avatar":"","keyring_entry":"master_key_v1","last_active_ms":10}]}"#,
    )
    .unwrap();

    assert_eq!(
        resolve_startup_primary_uid(&dir).as_deref(),
        Some("u_primary")
    );

    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let slot = std::sync::Mutex::new(Some(
        zaly_platform::single_instance::SingleInstanceGuard::acquire_for_profile(
            &dir,
            &zalo_domain::model::auth::AccountProfileTarget::PrimaryOrDefault,
            std::sync::Arc::new(|| {}),
            None,
        )
        .unwrap()
        .unwrap(),
    ));

    // Rebinding on LoggedInChanged(true) moves lock from <data_dir>/zaly.instance to accounts/u_primary/zaly.instance.
    assert!(rebind_instance_guard_for_profile(
        &dir,
        &zalo_domain::model::auth::AccountProfileTarget::Account("u_primary".into()),
        &slot,
        &tx,
    ));
    assert_eq!(
        slot.lock().unwrap().as_ref().unwrap().lock_path(),
        zalo_domain::paths::account_instance_lock_path(&dir, "u_primary").unwrap()
    );
    assert!(!dir.join("zaly.instance").exists());

    // Rebinding back on LoggedInChanged(false) restores <data_dir>/zaly.instance.
    assert!(rebind_instance_guard_for_profile(
        &dir,
        &zalo_domain::model::auth::AccountProfileTarget::PrimaryOrDefault,
        &slot,
        &tx,
    ));
    assert_eq!(
        slot.lock().unwrap().as_ref().unwrap().lock_path(),
        dir.join("zaly.instance")
    );

    // If another --account u_primary process already holds the lock, rebind activates it and returns false.
    let other_guard = zaly_platform::single_instance::SingleInstanceGuard::acquire_for_profile(
        &dir,
        &zalo_domain::model::auth::AccountProfileTarget::Account("u_primary".into()),
        std::sync::Arc::new(|| {}),
        None,
    )
    .unwrap()
    .unwrap();
    assert!(!rebind_instance_guard_for_profile(
        &dir,
        &zalo_domain::model::auth::AccountProfileTarget::Account("u_primary".into()),
        &slot,
        &tx,
    ));
    assert!(slot.lock().unwrap().is_none());

    drop(other_guard);
    let _ = std::fs::remove_dir_all(&dir);
}
