use std::collections::BTreeMap;

use zalo_domain::model::settings::StartupWindowPlan;

use super::{
    clamp_chat_window_geometry, hz_from_refresh_secs, select_main_window_plan,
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
fn should_start_minimized_respects_setting_cli_and_headless_self_test() {
    let empty = BTreeMap::new();
    let normal = CliOptions::from_args_and_map(["zaly"], &empty, None);
    assert!(!should_start_minimized(false, &normal));
    assert!(should_start_minimized(true, &normal));

    let minimized = CliOptions::from_args_and_map(["zaly", "--minimized"], &empty, None);
    assert!(should_start_minimized(false, &minimized));
    assert!(should_start_minimized(true, &minimized));

    let headless_self = CliOptions::from_args_and_map(
        ["zaly", "--minimized", "--self-test", "--headless"],
        &empty,
        None,
    );
    assert!(!should_start_minimized(true, &headless_self));
}
