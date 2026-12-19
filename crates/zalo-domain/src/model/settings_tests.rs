use super::*;

#[test]
fn shell_settings_patch_validates_fields_and_sanitizes_sounds() {
    let base = ShellSettings::default();
    let patched = base.apply_patch(&ShellSettingsPatch {
        theme: Some("light".into()),
        lang: Some("en".into()),
        noti_sound: Some("../evil/noti.mp3".into()),
        ringtone: Some("ringtone-classic.mp3".into()),
        hide_typing: Some(true),
        hide_seen: Some(true),
        sound_in_active_chat: Some(true),
        pin_strangers_group: Some(true),
        ..Default::default()
    });
    assert_eq!(patched.theme, "light");
    assert_eq!(patched.lang, "en");
    assert_eq!(patched.noti_sound, "noti.mp3");
    assert_eq!(patched.ringtone, "ringtone-classic.mp3");
    assert_eq!(patched.privacy_count(), 2);
    assert!(patched.sound_in_active_chat);
    assert!(patched.pin_strangers_group);

    let rejected = base.apply_patch(&ShellSettingsPatch {
        theme: Some("neon".into()),
        noti_sound: Some("bad.exe".into()),
        ..Default::default()
    });
    assert_eq!(rejected.theme, "system");
    assert_eq!(rejected.noti_sound, "");
}

#[test]
fn anti_peek_fields_helpers_patch_and_serde_roundtrip() {
    let base = ShellSettings::default();
    assert!(!base.is_anti_peek_active());
    assert_eq!(base.anti_peek_count(), 0);
    assert_eq!(base.privacy_count(), 0);

    let patched = base.apply_patch(&ShellSettingsPatch {
        privacy_hide_preview: Some(true),
        privacy_hide_names: Some(true),
        privacy_hide_info_panel: Some(true),
        media_viewer_bounds: Some(WindowGeometry {
            width: 1120,
            height: 760,
            x: 120,
            y: 80,
            maximized: false,
            scale: 1.0,
        }),
        ..Default::default()
    });
    assert!(patched.is_anti_peek_active());
    assert_eq!(patched.anti_peek_count(), 3);
    assert_eq!(patched.privacy_count(), 0);
    assert!(patched.privacy_hide_preview);
    assert!(!patched.privacy_hide_chat_content);
    assert!(!patched.privacy_hide_avatars);
    assert!(patched.privacy_hide_names);
    assert!(patched.privacy_hide_info_panel);
    assert_eq!(
        patched.media_viewer_bounds.as_ref().map(|g| g.width),
        Some(1120)
    );

    let json = serde_json::to_string(&patched).expect("serialize ShellSettings");
    let back: ShellSettings = serde_json::from_str(&json).expect("deserialize ShellSettings");
    assert_eq!(back, patched);

    let legacy: ShellSettings = serde_json::from_str(r#"{"theme":"light"}"#).expect("legacy");
    assert!(!legacy.is_anti_peek_active());
    assert!(!legacy.sound_in_active_chat);
    assert!(!legacy.pin_strangers_group);
    assert!(legacy.media_viewer_bounds.is_none());
}

#[test]
fn quick_react_accepts_zwj_unicode_up_to_64_bytes() {
    let family = "👨‍👩‍👧‍👦";
    assert!(family.len() > 24 && family.len() <= 64);
    let patched = ShellSettings::default().apply_patch(&ShellSettingsPatch {
        quick_react_default: Some(family.to_string()),
        quick_react_bar: Some(vec![family.to_string(), "🫡".to_string()]),
        ..Default::default()
    });
    assert_eq!(patched.quick_react_default, family);
    assert_eq!(patched.quick_react_bar, vec![family, "🫡"]);
}

#[test]
fn auto_lock_minutes_enforces_preset_allowlist() {
    let base = ShellSettings::default();
    assert_eq!(base.auto_lock_minutes, 0);
    for &m in AUTO_LOCK_PRESET_MINUTES {
        let next = base.apply_patch(&ShellSettingsPatch {
            auto_lock_minutes: Some(m),
            ..Default::default()
        });
        assert_eq!(next.auto_lock_minutes, m);
    }
    let rejected = base.apply_patch(&ShellSettingsPatch {
        auto_lock_minutes: Some(42),
        ..Default::default()
    });
    assert_eq!(rejected.auto_lock_minutes, 0);
}

#[test]
fn accent_color_and_window_translucency_validate_and_roundtrip() {
    let base = ShellSettings::default();
    assert_eq!(base.accent_color, "");
    assert!(base.window_translucency);

    let valid = base.apply_patch(&ShellSettingsPatch {
        accent_color: Some(" #AF52DE ".into()),
        window_translucency: Some(false),
        ..Default::default()
    });
    assert_eq!(valid.accent_color, "#af52de");
    assert!(!valid.window_translucency);

    let invalid = valid.apply_patch(&ShellSettingsPatch {
        accent_color: Some("#ZZZZZZ".into()),
        ..Default::default()
    });
    assert_eq!(invalid.accent_color, "#af52de");

    let cleared = valid.apply_patch(&ShellSettingsPatch {
        accent_color: Some("".into()),
        ..Default::default()
    });
    assert_eq!(cleared.accent_color, "");

    let legacy: ShellSettings = serde_json::from_str(r#"{"theme":"dark"}"#).expect("legacy");
    assert_eq!(legacy.accent_color, "");
    assert!(legacy.window_translucency);
    assert!(!legacy.high_contrast);
    assert!(!legacy.reduce_motion);
    assert_eq!(legacy.ui_scale_pct, 100);
    assert_eq!(legacy.last_settings_tab, "");

    let a11y = base.apply_patch(&ShellSettingsPatch {
        high_contrast: Some(true),
        reduce_motion: Some(true),
        ui_scale_pct: Some(150),
        last_settings_tab: Some("Appearance".into()),
        ..Default::default()
    });
    assert!(a11y.high_contrast);
    assert!(a11y.reduce_motion);
    assert_eq!(a11y.ui_scale_pct, 150);
    assert_eq!(a11y.last_settings_tab, "appearance");

    let bad_a11y = a11y.apply_patch(&ShellSettingsPatch {
        ui_scale_pct: Some(999),
        last_settings_tab: Some("../evil".into()),
        ..Default::default()
    });
    assert_eq!(bad_a11y.ui_scale_pct, 150);
    assert_eq!(bad_a11y.last_settings_tab, "appearance");
}

#[test]
fn ui_scale_presets_manual_zoom_oled_and_wallpaper_defaults() {
    assert_eq!(UI_SCALE_PRESETS, &[80, 90, 100, 110, 125, 150, 200]);
    assert_eq!(sanitize_ui_scale_pct(10), 80);
    assert_eq!(sanitize_ui_scale_pct(123), 123);
    assert_eq!(sanitize_ui_scale_pct(250), 200);

    let base = ShellSettings::default();
    let patched = base.apply_patch(&ShellSettingsPatch {
        theme: Some("oled".into()),
        ui_scale_pct: Some(125),
        ui_font_family: Some(" JetBrains Mono ".into()),
        start_minimized: Some(true),
        sidebar_collapsed: Some(true),
        dock_reveal_mode: Some(DockRevealMode::HoverEdge),
        dock_pill_y_ratio: Some(2.5),
        composer_fmt_open: Some(true),
        composer_default_style: Some("b,f_18".into()),
        ..Default::default()
    });
    assert_eq!(patched.theme, "oled");
    assert_eq!(patched.ui_scale_pct, 125);
    assert_eq!(patched.ui_font_family.as_deref(), Some("JetBrains Mono"));
    assert!(patched.start_minimized);
    assert!(patched.sidebar_collapsed);
    assert_eq!(patched.dock_reveal_mode, DockRevealMode::HoverEdge);
    assert!((patched.dock_pill_y_ratio - 0.95).abs() < 1e-6);
    assert!(patched.composer_fmt_open);
    assert_eq!(patched.composer_default_style.as_deref(), Some("b,f_18"));

    let cleared_font = patched.apply_patch(&ShellSettingsPatch {
        ui_font_family: Some("   ".into()),
        ..Default::default()
    });
    assert_eq!(cleared_font.ui_font_family, None);

    let wp: WallpaperConfig = serde_json::from_str("{}").expect("wallpaper default");
    assert_eq!(wp, WallpaperConfig::default());
    assert_eq!(wp.global_path, None);
    assert!(wp.per_thread.is_empty());
    assert!((wp.opacity - 0.35).abs() < 1e-6);
    assert!((wp.brightness - 1.0).abs() < 1e-6);
    assert!(!wp.blur);
}

#[test]
fn window_geometry_is_chat_layout_accepts_narrow_and_rejects_login() {
    let narrow = WindowGeometry {
        width: 420,
        height: 420,
        scale: 1.0,
        ..Default::default()
    };
    assert!(narrow.is_chat_layout());

    let login = WindowGeometry {
        width: 400,
        height: 640,
        scale: 1.0,
        ..Default::default()
    };
    assert!(!login.is_chat_layout());

    let login_hidpi = WindowGeometry {
        width: 800,
        height: 1280,
        scale: 2.0,
        ..Default::default()
    };
    assert!(!login_hidpi.is_chat_layout());
}
