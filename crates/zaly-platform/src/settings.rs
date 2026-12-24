//! Window geometry (`window-state.json`) and shell preferences (`shell-settings.json`) persistence.
//!
//! Contains only window dimensions and configuration flags — zero secrets or tokens.

use std::fs;
use std::path::{Path, PathBuf};

pub use zalo_domain::model::settings::{
    DockRevealMode, ShellSettings, ShellSettingsPatch, StartupWindowPlan, WallpaperConfig,
    WindowGeometry, default_quick_react_bar, default_quick_replies, sanitize_sound_file_name,
};

use crate::paths::{account_dir, default_downloads_dir, shell_settings_path, window_state_path};
use crate::process::{verify_private_dir, write_atomic_private};

/// Monitor rectangle `(x, y, width, height)` in logical pixels.
pub type Rect = (i32, i32, u32, u32);

/// Restored bounds `(x, y, w, h)` must have a meaningful visible intersection with at least one
/// monitor `(mx, my, mw, mh)` (`intersect_w >= (w / 3).clamp(120, 240)` and `intersect_h >= 80`,
/// with titlebar top inside or near the monitor), preventing off-screen placement when monitors are
/// unplugged or rearranged.
pub fn bounds_is_sane(x: i32, y: i32, w: f64, h: f64, monitors: &[(i32, i32, i32, i32)]) -> bool {
    if monitors.is_empty() {
        return true;
    }
    if !w.is_finite() || !h.is_finite() || w < 100.0 || h < 100.0 {
        return false;
    }
    let x0 = x as i64;
    let y0 = y as i64;
    let x1 = x0 + w.round() as i64;
    let y1 = y0 + h.round() as i64;
    let min_vis_w = ((w as i32) / 3).clamp(120, 240) as i64;
    let min_vis_h = 80i64;

    monitors.iter().any(|&(mx, my, mw, mh)| {
        if mw <= 0 || mh <= 0 {
            return false;
        }
        let mx0 = mx as i64;
        let my0 = my as i64;
        let mx1 = mx0 + mw as i64;
        let my1 = my0 + mh as i64;
        let ix = (x1.min(mx1) - x0.max(mx0)).max(0);
        let iy = (y1.min(my1) - y0.max(my0)).max(0);
        ix >= min_vis_w && iy >= min_vis_h && y0 >= my0 - 32
    })
}

/// Restored position must keep at least 1/3 of a standard window visible on some monitor,
/// preventing off-screen placement when monitors are plugged or unplugged.
pub fn position_is_sane(x: i32, y: i32, monitors: &[Rect]) -> bool {
    let signed: Vec<(i32, i32, i32, i32)> = monitors
        .iter()
        .map(|&(mx, my, mw, mh)| {
            (
                mx,
                my,
                mw.min(i32::MAX as u32) as i32,
                mh.min(i32::MAX as u32) as i32,
            )
        })
        .collect();
    bounds_is_sane(x, y, 420.0, 420.0, &signed)
}

/// Read persisted window geometry; missing or corrupted file falls back to default.
pub fn load_window_state(dir: &Path) -> WindowGeometry {
    fs::read_to_string(window_state_path(dir))
        .ok()
        .and_then(|s| serde_json::from_str::<WindowGeometry>(&s).ok())
        .filter(|w| w.is_valid())
        .unwrap_or_default()
}

/// Best-effort atomic write (CSPRNG temp + `0600` + `rename`) for window geometry.
pub fn save_window_state(dir: &Path, state: &WindowGeometry) {
    if !state.is_valid() {
        return;
    }
    let path = window_state_path(dir);
    if let Ok(json) = serde_json::to_string(state) {
        let _ = write_atomic_private(&path, json.as_bytes());
    }
}

/// Strip account-scoped security and personal fields, leaving only non-sensitive global UI/startup
/// preferences (`theme`, `lang`, `font_size`, `ui_font_family`, `start_minimized`,
/// `sidebar_collapsed`, `dock_*`, `composer_*`, notifications, tray, autostart, sound, quick-react).
pub fn sanitize_global_shell_settings(settings: &ShellSettings) -> ShellSettings {
    let mut out = settings.clone();
    out.auto_lock_minutes = 0;
    out.privacy_hide_preview = false;
    out.privacy_hide_chat_content = false;
    out.privacy_hide_avatars = false;
    out.privacy_hide_names = false;
    out.privacy_hide_info_panel = false;
    out.hide_typing = false;
    out.hide_delivered = false;
    out.hide_seen = false;
    out.quick_reply_enabled = true;
    out.quick_replies = default_quick_replies();
    out.download_dir = String::new();
    out.anti_recall_enabled = true;
    out.anti_recall_show_inline = true;
    out.anti_recall_prefetch_media = true;
    out.anti_recall_max_file_mb = 20;
    out.anti_recall_quota_mb = 512;
    out.wallpaper = WallpaperConfig::default();
    out.virtual_bg_custom_path = None;
    out
}

/// Overlay account-scoped security and personal fields from `account` onto `global` UI prefs.
pub fn merge_account_settings(global: &ShellSettings, account: &ShellSettings) -> ShellSettings {
    let mut out = sanitize_global_shell_settings(global);
    out.auto_lock_minutes = account.auto_lock_minutes;
    out.privacy_hide_preview = account.privacy_hide_preview;
    out.privacy_hide_chat_content = account.privacy_hide_chat_content;
    out.privacy_hide_avatars = account.privacy_hide_avatars;
    out.privacy_hide_names = account.privacy_hide_names;
    out.privacy_hide_info_panel = account.privacy_hide_info_panel;
    out.hide_typing = account.hide_typing;
    out.hide_delivered = account.hide_delivered;
    out.hide_seen = account.hide_seen;
    out.quick_reply_enabled = account.quick_reply_enabled;
    out.quick_replies = account.quick_replies.clone();
    out.download_dir = account.download_dir.clone();
    out.anti_recall_enabled = account.anti_recall_enabled;
    out.anti_recall_show_inline = account.anti_recall_show_inline;
    out.anti_recall_prefetch_media = account.anti_recall_prefetch_media;
    out.anti_recall_max_file_mb = account.anti_recall_max_file_mb;
    out.anti_recall_quota_mb = account.anti_recall_quota_mb;
    out.wallpaper = account.wallpaper.sanitized();
    out.virtual_bg_custom_path = account
        .virtual_bg_custom_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 1024 && !s.chars().any(char::is_control))
        .map(str::to_string);
    out
}

/// Path to per-account settings (`<data_dir>/accounts/<uid>/shell-settings.json`).
pub fn account_shell_settings_path(data_dir: &Path, uid: &str) -> Option<PathBuf> {
    account_dir(data_dir, uid).map(|d| d.join("shell-settings.json"))
}

fn load_raw_shell_settings(path: &Path) -> Option<ShellSettings> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<ShellSettings>(&s).ok())
}

/// Read persisted non-sensitive global shell settings; missing or corrupted file falls back to
/// default. Account-scoped fields (`auto_lock_minutes`, `privacy_*`, `hide_*`, `quick_replies`,
/// `download_dir`) are stripped so they never leak across accounts.
pub fn load_shell_settings(dir: &Path) -> ShellSettings {
    load_raw_shell_settings(&shell_settings_path(dir))
        .map(|s| sanitize_global_shell_settings(&s))
        .unwrap_or_default()
}

/// Best-effort atomic write (`0600`) for global non-sensitive shell settings.
/// Strips account-scoped security/personal fields before persisting to global `shell-settings.json`.
pub fn save_shell_settings(dir: &Path, settings: &ShellSettings) {
    let path = shell_settings_path(dir);
    let safe = sanitize_global_shell_settings(settings);
    if let Ok(json) = serde_json::to_string_pretty(&safe) {
        let _ = write_atomic_private(&path, json.as_bytes());
    }
}

/// Load settings for account `uid` (`accounts/<uid>/shell-settings.json`), migrating legacy global
/// account-scoped settings on first load and scrubbing them from global `shell-settings.json`.
pub fn load_account_settings(data_dir: &Path, uid: &str) -> ShellSettings {
    let global = load_shell_settings(data_dir);
    let Some(acc_path) = account_shell_settings_path(data_dir, uid) else {
        return global;
    };
    if let Some(acc) = load_raw_shell_settings(&acc_path) {
        return merge_account_settings(&global, &acc);
    }
    let global_path = shell_settings_path(data_dir);
    if let Some(legacy) = load_raw_shell_settings(&global_path) {
        let migrated = merge_account_settings(&global, &legacy);
        save_account_settings(data_dir, uid, &migrated);
        // Scrub migrated account-scoped fields from global shell-settings.json so subsequent
        // logins on a shared installation cannot inherit them.
        save_shell_settings(data_dir, &global);
        return migrated;
    }
    global
}

/// Persist account-scoped settings to `<data_dir>/accounts/<uid>/shell-settings.json` (`0600`
/// inside a `0700` account directory).
pub fn save_account_settings(data_dir: &Path, uid: &str, settings: &ShellSettings) {
    let Some(acc_path) = account_shell_settings_path(data_dir, uid) else {
        return;
    };
    if let Some(parent) = acc_path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
        let _ = verify_private_dir(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = write_atomic_private(&acc_path, json.as_bytes());
    }
}

/// Remove persisted per-account shell settings on account wipe/logout.
pub fn delete_account_settings(data_dir: &Path, uid: &str) {
    if let Some(acc_path) = account_shell_settings_path(data_dir, uid) {
        let _ = fs::remove_file(acc_path);
    }
}

/// Compute startup window geometry and background color before opening the main GPUI window.
pub fn startup_window_plan(data_dir: &Path) -> StartupWindowPlan {
    let has_saved_session = fs::read_to_string(crate::paths::session_path(data_dir))
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
        .map(|v| {
            let uid = v.get("uid").and_then(|x| x.as_str()).unwrap_or("").trim();
            let cookies = v
                .get("cookies")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim();
            let enc = v
                .get("encrypted_secrets")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim();
            !uid.is_empty() && (!cookies.is_empty() || !enc.is_empty())
        })
        .unwrap_or(false);

    let settings = load_shell_settings(data_dir);
    let bg_rgba = match settings.theme.as_str() {
        "light" => (245, 246, 248, 255),
        "oled" => (0, 0, 0, 255),
        _ => (7, 10, 16, 255),
    };

    if !has_saved_session {
        return StartupWindowPlan {
            has_saved_session: false,
            inner_w: 400.0,
            inner_h: 640.0,
            min_w: 340.0,
            min_h: 500.0,
            maximized: false,
            bg_rgba,
        };
    }

    let saved = load_window_state(data_dir);
    let (inner_w, inner_h) = if saved.is_chat_layout() {
        let (w, h) = saved.logical_size();
        (w.clamp(420.0, 2560.0), h.clamp(420.0, 1600.0))
    } else {
        (1180.0, 780.0)
    };
    StartupWindowPlan {
        has_saved_session: true,
        inner_w,
        inner_h,
        min_w: 420.0,
        min_h: 420.0,
        maximized: saved.is_chat_layout() && saved.maximized,
        bg_rgba,
    }
}

/// Desired chat window size after login (from persisted state or default 1180x780).
pub fn saved_chat_window_size(data_dir: &Path) -> (f64, f64, bool) {
    let (_, w, h, maximized) = saved_chat_window_bounds(data_dir);
    (w, h, maximized)
}

/// Desired chat window bounds `(Option<(x, y)>, width, height, maximized)` in logical pixels.
pub fn saved_chat_window_bounds(data_dir: &Path) -> (Option<(f64, f64)>, f64, f64, bool) {
    let saved = load_window_state(data_dir);
    if saved.is_chat_layout() {
        let (w, h) = saved.logical_size();
        let pos = if saved.x != 0 || saved.y != 0 {
            Some(saved.logical_position())
        } else {
            None
        };
        (
            pos,
            w.clamp(420.0, 2560.0),
            h.clamp(420.0, 1600.0),
            saved.maximized,
        )
    } else {
        (None, 1180.0, 780.0, false)
    }
}

/// Persist logical chat window bounds `(x, y, width, height, scale, maximized)` while rejecting
/// the compact QR login window (`400x640`) or invalid sizes (`< 420x420`).
pub fn save_window_bounds(
    data_dir: &Path,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    maximized: bool,
) {
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
        return;
    }
    let is_login = (width - 400.0).abs() <= 4.0 && (height - 640.0).abs() <= 4.0;
    if is_login || width < 420.0 || height < 420.0 {
        return;
    }
    let safe_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    // Ceil when fractional DPI rounding (e.g. 420.0 * 1.11 = 466.2) would round back below 420.0.
    let mut phys_w = (width * safe_scale).round().max(0.0) as u32;
    let mut phys_h = (height * safe_scale).round().max(0.0) as u32;
    if (phys_w as f64 / safe_scale) < 420.0 {
        phys_w = (width * safe_scale).ceil().max(0.0) as u32;
    }
    if (phys_h as f64 / safe_scale) < 420.0 {
        phys_h = (height * safe_scale).ceil().max(0.0) as u32;
    }
    let candidate = WindowGeometry {
        width: phys_w,
        height: phys_h,
        x: (x * safe_scale).round() as i32,
        y: (y * safe_scale).round() as i32,
        maximized,
        scale: safe_scale,
    };
    if !candidate.is_valid() || !candidate.is_chat_layout() {
        return;
    }
    save_window_state(data_dir, &candidate);
}

/// Effective download directory: user-selected `download_dir` if non-empty, otherwise OS
/// `default_downloads_dir()`.
pub fn effective_download_dir(settings: &ShellSettings) -> PathBuf {
    let trimmed = settings.download_dir.trim();
    if !trimmed.is_empty() {
        return PathBuf::from(trimmed);
    }
    default_downloads_dir()
}

#[cfg(test)]
mod tests {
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
        assert_eq!(obj.len(), 64);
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
}
