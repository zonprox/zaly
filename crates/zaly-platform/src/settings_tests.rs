use super::*;

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "zaly-shell-ws-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn window_state_roundtrip() {
    let dir = temp_dir("rt");
    let st = WindowGeometry {
        width: 1366,
        height: 800,
        x: 120,
        y: 60,
        maximized: false,
        scale: 1.25,
    };
    save_window_state(&dir, &st);
    let back = load_window_state(&dir);
    assert_eq!(back, st);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn corrupted_file_falls_back_to_default() {
    let dir = temp_dir("bad");
    fs::write(window_state_path(&dir), "{ not json !!").unwrap();
    assert_eq!(load_window_state(&dir), WindowGeometry::default());
    fs::write(shell_settings_path(&dir), "{{{").unwrap();
    assert_eq!(load_shell_settings(&dir), ShellSettings::default());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn invalid_size_not_saved_or_restored() {
    let dir = temp_dir("inv");
    save_window_state(
        &dir,
        &WindowGeometry {
            width: 50,
            height: 10,
            ..Default::default()
        },
    );
    assert!(!window_state_path(&dir).exists());
    let login = WindowGeometry {
        width: 400,
        height: 640,
        x: 10,
        y: 10,
        ..Default::default()
    };
    assert!(login.is_valid());
    assert!(!login.is_chat_layout());
    let chat = WindowGeometry {
        width: 1180,
        height: 780,
        x: 10,
        y: 10,
        ..Default::default()
    };
    assert!(chat.is_chat_layout());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn chat_layout_gate_is_dpi_aware() {
    let login_hidpi = WindowGeometry {
        width: 800,
        height: 1280,
        x: 10,
        y: 10,
        scale: 2.0,
        ..Default::default()
    };
    assert!(!login_hidpi.is_chat_layout());
    let chat_hidpi = WindowGeometry {
        width: 2360,
        height: 1560,
        x: 10,
        y: 10,
        scale: 2.0,
        ..Default::default()
    };
    assert!(chat_hidpi.is_chat_layout());
}

#[test]
fn position_sanity() {
    let monitors = vec![(0, 0, 1920, 1080), (1920, 0, 1280, 1024)];
    assert!(position_is_sane(100, 50, &monitors));
    assert!(position_is_sane(1930, 10, &monitors));
    assert!(!position_is_sane(50_000, 50, &monitors));
    assert!(!position_is_sane(-800, 400, &monitors));
    assert!(position_is_sane(9999, 9999, &[]));
}

#[test]
fn logical_conversion_uses_scale() {
    let st = WindowGeometry {
        width: 2000,
        height: 1200,
        x: 200,
        y: 100,
        scale: 2.0,
        maximized: false,
    };
    assert_eq!(st.logical_size(), (1000.0, 600.0));
    assert_eq!(st.logical_position(), (100.0, 50.0));
}

#[test]
fn settings_patch_merge_sanitizes_sound_paths() {
    let base = ShellSettings::default();
    let patch = ShellSettingsPatch {
        notifications: Some(false),
        minimize_to_tray: Some(true),
        noti_sound: Some("../../etc/passwd.mp3".into()),
        ringtone: Some("my ring.mp3".into()),
        ..Default::default()
    };
    let merged = base.apply_patch(&patch);
    assert!(!merged.notifications);
    assert!(merged.sound);
    assert!(merged.minimize_to_tray);
    assert_eq!(merged.noti_sound, "passwd.mp3");
    assert_eq!(merged.ringtone, "my ring.mp3");
}

#[test]
fn sanitize_file_name_rules() {
    assert_eq!(sanitize_sound_file_name("noti-x.mp3"), "noti-x.mp3");
    assert_eq!(
        sanitize_sound_file_name("/a/b/ringtone z.ogg"),
        "ringtone z.ogg"
    );
    assert_eq!(sanitize_sound_file_name("evil.sh"), "");
    assert_eq!(sanitize_sound_file_name("..mp3"), "");
    assert_eq!(sanitize_sound_file_name(""), "");
    assert_eq!(sanitize_sound_file_name("weird;rm.mp3"), "");
}

#[test]
fn save_shell_settings_roundtrip() {
    let dir = temp_dir("set");
    let s = ShellSettings {
        notifications: false,
        minimize_to_tray: false,
        sound: true,
        noti_sound: "a.wav".into(),
        ringtone: String::new(),
        ..Default::default()
    };
    save_shell_settings(&dir, &s);
    assert_eq!(load_shell_settings(&dir), s);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn shell_settings_serde_json_roundtrip_keeps_keys() {
    let s = ShellSettings {
        theme: "light".into(),
        accent_color: "#af52de".into(),
        window_translucency: false,
        high_contrast: true,
        reduce_motion: true,
        ui_scale_pct: 130,
        ui_font_family: Some("Inter".into()),
        last_settings_tab: "privacy".into(),
        lang: "en".into(),
        font_size: "lg".into(),
        send_on_enter: false,
        notifications: false,
        notify_hide_preview: true,
        notify_when_focused: true,
        minimize_to_tray: true,
        start_minimized: true,
        sidebar_collapsed: true,
        info_panel_width: 420.0,
        dock_reveal_mode: DockRevealMode::HoverEdge,
        dock_pill_y_ratio: 0.6,
        composer_fmt_open: true,
        composer_default_style: Some("b".into()),
        wallpaper: WallpaperConfig::default(),
        autostart: true,
        auto_check_updates: false,
        cap_60fps: true,
        sound: false,
        sound_in_active_chat: true,
        noti_sound: "noti-pop.mp3".into(),
        ringtone: "ringtone-a.mp3".into(),
        pin_strangers_group: true,
        media_viewer_bounds: None,
        hide_typing: true,
        hide_delivered: false,
        hide_seen: true,
        privacy_hide_preview: true,
        privacy_hide_chat_content: false,
        privacy_hide_avatars: true,
        privacy_hide_names: true,
        privacy_hide_info_panel: false,
        auto_lock_minutes: 15,
        quick_reply_enabled: true,
        quick_replies: vec!["Busy right now".into()],
        quick_react_default: "/-heart".into(),
        quick_react_bar: default_quick_react_bar(),
        download_dir: String::new(),
        last_download_dir: "/tmp/zaly-downloads".into(),
        auto_download_threads: ["thread_1".into()].into_iter().collect(),
        anti_recall_enabled: true,
        anti_recall_show_inline: true,
        anti_recall_prefetch_media: true,
        anti_recall_max_file_mb: 20,
        anti_recall_quota_mb: 512,
        screenshot_hotkey: "Ctrl+Alt+S".into(),
        screenshot_hide_hotkey: "Ctrl+Alt+A".into(),
        ocr_enabled: true,
        ocr_auto_detect_lightbox: true,
        ocr_active_pack: "latin".into(),
        custom_hotkeys: Default::default(),
        call_input_device: "mic-1".into(),
        call_output_device: "spk-1".into(),
        call_camera_device: "/dev/video0".into(),
        call_noise_suppression: true,
        video_mirror: true,
        video_filter: zalo_domain::model::call::VideoFilter::Natural,
        virtual_bg_mode: zalo_domain::model::call::VirtualBgMode::None,
        virtual_bg_custom_path: None,
    };
    let json = serde_json::to_string(&s).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    let obj = v.as_object().unwrap();
    assert_eq!(obj.len(), 67);
    assert_eq!(v["info_panel_width"], 420.0);
    assert_eq!(v["last_download_dir"], "/tmp/zaly-downloads");
    assert_eq!(v["auto_download_threads"], serde_json::json!(["thread_1"]));
    assert_eq!(v["sound_in_active_chat"], true);
    assert_eq!(v["pin_strangers_group"], true);
    assert!(v["media_viewer_bounds"].is_null());
    assert_eq!(v["auto_lock_minutes"], 15);
    assert_eq!(v["theme"], "light");
    assert_eq!(v["accent_color"], "#af52de");
    assert_eq!(v["window_translucency"], false);
    assert_eq!(v["high_contrast"], true);
    assert_eq!(v["reduce_motion"], true);
    assert_eq!(v["ui_scale_pct"], 130);
    assert_eq!(v["last_settings_tab"], "privacy");
    assert_eq!(v["lang"], "en");
    assert_eq!(v["font_size"], "lg");
    assert_eq!(v["send_on_enter"], false);
    assert_eq!(v["notifications"], false);
    assert_eq!(v["notify_hide_preview"], true);
    assert_eq!(v["notify_when_focused"], true);
    assert_eq!(v["minimize_to_tray"], true);
    assert_eq!(v["autostart"], true);
    assert_eq!(v["cap_60fps"], true);
    assert_eq!(v["sound"], false);
    assert_eq!(v["noti_sound"], "noti-pop.mp3");
    assert_eq!(v["ringtone"], "ringtone-a.mp3");
    assert_eq!(v["hide_typing"], true);
    assert_eq!(v["hide_seen"], true);
    assert_eq!(v["privacy_hide_preview"], true);
    assert_eq!(v["privacy_hide_chat_content"], false);
    assert_eq!(v["privacy_hide_avatars"], true);
    assert_eq!(v["privacy_hide_names"], true);
    assert_eq!(v["privacy_hide_info_panel"], false);
    assert_eq!(v["quick_reply_enabled"], true);
    let back: ShellSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(back, s);
}

#[test]
fn settings_patch_validates_theme_and_font_size() {
    let base = ShellSettings::default();
    let merged = base.apply_patch(&ShellSettingsPatch {
        theme: Some("light".into()),
        font_size: Some("lg".into()),
        send_on_enter: Some(false),
        notify_hide_preview: Some(true),
        notify_when_focused: Some(true),
        cap_60fps: Some(true),
        ..Default::default()
    });
    assert_eq!(merged.theme, "light");
    assert_eq!(merged.font_size, "lg");
    assert!(!merged.send_on_enter);
    assert!(merged.notify_hide_preview);
    assert!(merged.notify_when_focused);
    assert!(merged.cap_60fps);

    let rejected = merged.apply_patch(&ShellSettingsPatch {
        theme: Some("neon-rainbow".into()),
        font_size: Some("huge".into()),
        ..Default::default()
    });
    assert_eq!(rejected.theme, "light");
    assert_eq!(rejected.font_size, "lg");
}

#[test]
fn clamped_logical_size_prevents_overscan_creep() {
    let bloated = WindowGeometry {
        width: 4184,
        height: 3382,
        x: 0,
        y: 0,
        maximized: false,
        scale: 2.0,
    };
    assert_eq!(bloated.clamped_logical_size(1440.0, 860.0), (1440.0, 860.0));
    let tiny = WindowGeometry {
        width: 360,
        height: 400,
        scale: 1.0,
        ..Default::default()
    };
    assert_eq!(tiny.clamped_logical_size(1440.0, 860.0), (420.0, 420.0));
}

#[test]
fn shell_settings_missing_fields_fall_back_to_defaults() {
    let v: ShellSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(v, ShellSettings::default());
    assert!(v.notifications && v.minimize_to_tray && v.sound);
    assert!(!v.is_anti_peek_active());
    assert!(!v.privacy_hide_preview && !v.privacy_hide_chat_content);
    assert!(!v.privacy_hide_avatars && !v.privacy_hide_names && !v.privacy_hide_info_panel);
    let v2: ShellSettings = serde_json::from_str(r#"{"sound": false}"#).unwrap();
    assert!(!v2.sound);
    assert!(v2.notifications && v2.minimize_to_tray);

    let dir = temp_dir("badtype");
    fs::write(shell_settings_path(&dir), r#"{"notifications": "on"}"#).unwrap();
    assert_eq!(load_shell_settings(&dir), ShellSettings::default());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn account_settings_isolate_sensitive_fields_and_migrate_legacy_global() {
    let dir = temp_dir("acct-iso");
    let legacy = ShellSettings {
        theme: "light".into(),
        auto_lock_minutes: 15,
        privacy_hide_names: true,
        hide_seen: true,
        quick_replies: vec!["Secret reply".into()],
        download_dir: "/home/alice/Vault".into(),
        ..Default::default()
    };
    // Simulate a legacy global shell-settings.json on disk.
    let json = serde_json::to_string_pretty(&legacy).unwrap();
    fs::write(shell_settings_path(&dir), json).unwrap();

    // Unauthenticated global load must strip account-scoped sensitive fields.
    let global_loaded = load_shell_settings(&dir);
    assert_eq!(global_loaded.theme, "light");
    assert_eq!(global_loaded.auto_lock_minutes, 0);
    assert!(!global_loaded.privacy_hide_names);
    assert!(!global_loaded.hide_seen);
    assert!(global_loaded.download_dir.is_empty());

    // First load for Account A migrates legacy account-scoped fields and scrubs global file.
    let acc_a = load_account_settings(&dir, "uid_a");
    assert_eq!(acc_a.auto_lock_minutes, 15);
    assert!(acc_a.privacy_hide_names);
    assert!(acc_a.hide_seen);
    assert_eq!(acc_a.quick_replies, vec!["Secret reply"]);
    assert_eq!(acc_a.download_dir, "/home/alice/Vault");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let acc_file = account_shell_settings_path(&dir, "uid_a").unwrap();
        let mode = fs::metadata(&acc_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Account B must not inherit Account A's migrated settings.
    let acc_b = load_account_settings(&dir, "uid_b");
    assert_eq!(acc_b.auto_lock_minutes, 0);
    assert!(!acc_b.privacy_hide_names);
    assert!(acc_b.download_dir.is_empty());

    // Account B disabling auto-lock does not affect Account A.
    save_account_settings(&dir, "uid_b", &acc_b);
    assert_eq!(load_account_settings(&dir, "uid_a").auto_lock_minutes, 15);

    delete_account_settings(&dir, "uid_a");
    assert!(!account_shell_settings_path(&dir, "uid_a").unwrap().exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn global_vs_account_wallpaper_isolation_and_window_bounds() {
    let dir = temp_dir("wp-bounds");
    let mut wp = WallpaperConfig {
        global_path: Some("/tmp/alice-bg.png".into()),
        ..Default::default()
    };
    wp.per_thread
        .insert("thread_secret".into(), "/tmp/thread-bg.png".into());

    let alice = ShellSettings {
        ui_font_family: Some("JetBrains Mono".into()),
        start_minimized: true,
        sidebar_collapsed: true,
        dock_reveal_mode: DockRevealMode::HoverEdge,
        composer_fmt_open: true,
        wallpaper: wp,
        virtual_bg_custom_path: Some("/tmp/accounts/alice/vbg_custom.png".into()),
        ..Default::default()
    };
    save_shell_settings(&dir, &alice);
    save_account_settings(&dir, "alice", &alice);

    let global = load_shell_settings(&dir);
    assert_eq!(global.ui_font_family.as_deref(), Some("JetBrains Mono"));
    assert!(global.start_minimized);
    assert!(global.sidebar_collapsed);
    assert_eq!(global.dock_reveal_mode, DockRevealMode::HoverEdge);
    assert!(global.composer_fmt_open);
    assert_eq!(global.wallpaper, WallpaperConfig::default());
    assert_eq!(global.virtual_bg_custom_path, None);

    let bob = load_account_settings(&dir, "bob");
    assert_eq!(bob.wallpaper, WallpaperConfig::default());
    assert_eq!(bob.virtual_bg_custom_path, None);
    let alice_back = load_account_settings(&dir, "alice");
    assert_eq!(
        alice_back.virtual_bg_custom_path.as_deref(),
        Some("/tmp/accounts/alice/vbg_custom.png")
    );
    assert_eq!(
        alice_back.wallpaper.global_path.as_deref(),
        Some("/tmp/alice-bg.png")
    );
    assert_eq!(
        alice_back
            .wallpaper
            .per_thread
            .get("thread_secret")
            .map(String::as_str),
        Some("/tmp/thread-bg.png")
    );

    // Compact 400x640 login window bounds must not overwrite saved chat window bounds.
    save_window_bounds(&dir, 140.0, 90.0, 480.0, 620.0, 1.5, false);
    save_window_bounds(&dir, 50.0, 50.0, 400.0, 640.0, 1.0, false);
    let (pos, w, h, max) = saved_chat_window_bounds(&dir);
    assert_eq!(pos, Some((140.0, 90.0)));
    assert!((w - 480.0).abs() < 1.0);
    assert!((h - 620.0).abs() < 1.0);
    assert!(!max);

    // Fractional DPI (1.11) on 420x420 must round up instead of failing < 420.0 check.
    save_window_bounds(&dir, 100.0, 80.0, 420.0, 420.0, 1.11, false);
    let (fpos, fw, fh, _) = saved_chat_window_bounds(&dir);
    assert!(fpos.is_some());
    assert!(fw >= 420.0 && fh >= 420.0);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bounds_is_sane_handles_offscreen_and_right_edge_monitors() {
    let fhd = [(0, 0, 1920, 1080)];
    assert!(!bounds_is_sane(-500, 100, 420.0, 420.0, &fhd));
    assert!(bounds_is_sane(1420, 100, 500.0, 780.0, &fhd));
    let uhd = [(0, 0, 3840, 2160)];
    assert!(bounds_is_sane(2660, 100, 1180.0, 780.0, &uhd));
    // Off-bottom titlebar rejected
    assert!(!bounds_is_sane(100, 1050, 500.0, 500.0, &fhd));
}

#[test]
fn clamp_window_rect_to_monitors_handles_valid_oversized_and_unplugged_monitors() {
    let dual = [(0, 0, 1920, 1080), (1920, 0, 1280, 1024)];

    // Valid position on secondary monitor stays on secondary monitor, clamped within bounds.
    let (x, y, w, h) =
        clamp_window_rect_to_monitors(2000.0, 60.0, 1000.0, 700.0, 420.0, 420.0, &dual).unwrap();
    assert_eq!((x, y, w, h), (2000.0, 60.0, 1000.0, 700.0));

    // Oversized window on secondary monitor clamps down to monitor size and stays inside.
    let (x2, y2, w2, h2) =
        clamp_window_rect_to_monitors(2800.0, 500.0, 1600.0, 1200.0, 420.0, 420.0, &dual).unwrap();
    assert!(x2 >= 1920.0 && x2 + w2 <= 3200.0);
    assert!(y2 >= 0.0 && y2 + h2 <= 1024.0);
    assert_eq!((w2, h2), (1280.0, 1024.0));

    // Secondary monitor unplugged -> re-anchors cleanly onto primary monitor!
    let primary_only = [(0, 0, 1920, 1080)];
    let (rx, ry, rw, rh) =
        clamp_window_rect_to_monitors(2400.0, 120.0, 1180.0, 780.0, 420.0, 420.0, &primary_only)
            .unwrap();
    assert!(rx >= 0.0 && rx + rw <= 1920.0);
    assert!(ry >= 0.0 && ry + rh <= 1080.0);
    assert_eq!((rw, rh), (1180.0, 780.0));
    assert!(bounds_is_sane(
        rx.round() as i32,
        ry.round() as i32,
        rw,
        rh,
        &primary_only
    ));

    // Undersized window grows to minimum size.
    let (_, _, mw, mh) =
        clamp_window_rect_to_monitors(100.0, 100.0, 200.0, 250.0, 420.0, 420.0, &primary_only)
            .unwrap();
    assert_eq!((mw, mh), (420.0, 420.0));

    // Empty monitors clamps only size; non-finite rejects.
    let (_, _, ew, eh) =
        clamp_window_rect_to_monitors(100.0, 100.0, 200.0, 300.0, 420.0, 420.0, &[]).unwrap();
    assert_eq!((ew, eh), (420.0, 420.0));
    assert!(
        clamp_window_rect_to_monitors(f64::NAN, 0.0, 800.0, 600.0, 420.0, 420.0, &dual).is_none()
    );
}

#[test]
fn profile_scoped_window_plan_and_bounds_isolate_accounts_and_staging() {
    let dir = temp_dir("profile-bounds");

    // Primary legacy session + bounds
    fs::write(
        crate::paths::session_path(&dir),
        r#"{"uid":"111","cookies":"c=1"}"#,
    )
    .unwrap();
    save_window_bounds(&dir, 40.0, 50.0, 1100.0, 720.0, 1.0, false);

    // Account 222 session + bounds
    let acc2_dir = crate::paths::account_dir(&dir, "222").unwrap();
    fs::create_dir_all(&acc2_dir).unwrap();
    fs::write(
        crate::paths::account_session_path(&dir, "222").unwrap(),
        r#"{"uid":"222","encrypted_secrets":"enc"}"#,
    )
    .unwrap();
    save_window_bounds_for_profile(
        &dir,
        &AccountProfileTarget::Account("222".into()),
        300.0,
        200.0,
        960.0,
        680.0,
        1.0,
        true,
    );

    let p1 = startup_window_plan_for_profile(&dir, &AccountProfileTarget::PrimaryOrDefault);
    assert!(p1.has_saved_session);
    assert_eq!(
        (p1.inner_w, p1.inner_h, p1.maximized),
        (1100.0, 720.0, false)
    );

    let p2 = startup_window_plan_for_profile(&dir, &AccountProfileTarget::Account("222".into()));
    assert!(p2.has_saved_session);
    assert_eq!((p2.inner_w, p2.inner_h, p2.maximized), (960.0, 680.0, true));

    let b2 =
        saved_chat_window_bounds_for_profile(&dir, &AccountProfileTarget::Account("222".into()));
    assert_eq!(b2, (Some((300.0, 200.0)), 960.0, 680.0, true));

    // AddAccountStaging ignores primary session and boots 400x640 QR login.
    let ps = startup_window_plan_for_profile(&dir, &AccountProfileTarget::AddAccountStaging);
    assert!(!ps.has_saved_session);
    assert_eq!(
        (ps.inner_w, ps.inner_h, ps.maximized),
        (400.0, 640.0, false)
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bounds_is_sane_and_clamp_do_not_overflow_on_extreme_f64_dimensions() {
    let fhd = [(0, 0, 1920, 1080)];

    // Extreme finite dimensions with positive origin must saturate instead of panicking.
    assert!(bounds_is_sane(100, 100, f64::MAX, f64::MAX, &fhd));
    let clamped =
        clamp_window_rect_to_monitors(100.0, 100.0, f64::MAX, f64::MAX, 420.0, 420.0, &fhd)
            .unwrap();
    assert_eq!(clamped, (0.0, 0.0, 1920.0, 1080.0));

    // Extreme origin with normal or extreme dimensions re-anchors safely onto monitor.
    assert!(!bounds_is_sane(
        i32::MAX,
        i32::MAX,
        f64::MAX,
        f64::MAX,
        &fhd
    ));
    let anchored =
        clamp_window_rect_to_monitors(f64::MAX, f64::MAX, 800.0, 600.0, 420.0, 420.0, &fhd)
            .unwrap();
    assert!(anchored.0 >= 0.0 && anchored.0 + anchored.2 <= 1920.0);
    assert!(anchored.1 >= 0.0 && anchored.1 + anchored.3 <= 1080.0);
}
