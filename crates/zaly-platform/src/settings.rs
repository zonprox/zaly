//! Window geometry (`window-state.json`) and shell preferences (`shell-settings.json`) persistence.
//!
//! Contains only window dimensions and configuration flags — zero secrets or tokens.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use zalo_domain::model::auth::{AccountProfileSummary, AccountProfileTarget};
pub use zalo_domain::model::settings::{
    DockRevealMode, INFO_PANEL_DEFAULT_W, INFO_PANEL_MAX_W, INFO_PANEL_MIN_W, ShellSettings,
    ShellSettingsPatch, StartupWindowPlan, WallpaperConfig, WindowGeometry,
    default_quick_react_bar, default_quick_replies, sanitize_sound_file_name,
};

use crate::paths::{
    MASTER_KEY_ENTRY, account_dir, account_session_path, account_window_state_path,
    accounts_registry_path, default_downloads_dir, session_path, shell_settings_path,
    validate_account_uid, window_state_path,
};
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
    let x1 = x0.saturating_add(w.round() as i64);
    let y1 = y0.saturating_add(h.round() as i64);
    let min_vis_w = (w / 3.0).round().clamp(120.0, 240.0) as i64;
    let min_vis_h = 80i64;

    monitors.iter().any(|&(mx, my, mw, mh)| {
        if mw <= 0 || mh <= 0 {
            return false;
        }
        let mx0 = mx as i64;
        let my0 = my as i64;
        let mx1 = mx0.saturating_add(mw as i64);
        let my1 = my0.saturating_add(mh as i64);
        let ix = x1.min(mx1).saturating_sub(x0.max(mx0)).max(0);
        let iy = y1.min(my1).saturating_sub(y0.max(my0)).max(0);
        ix >= min_vis_w && iy >= min_vis_h && y0 >= my0.saturating_sub(32)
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
    out.info_panel_width = if out.info_panel_width.is_finite() {
        out.info_panel_width
            .clamp(INFO_PANEL_MIN_W, INFO_PANEL_MAX_W)
    } else {
        INFO_PANEL_DEFAULT_W
    };
    out.quick_reply_enabled = true;
    out.quick_replies = default_quick_replies();
    out.download_dir = String::new();
    out.last_download_dir = String::new();
    out.auto_download_threads.clear();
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
    out.last_download_dir = account.last_download_dir.clone();
    out.auto_download_threads = account.auto_download_threads.clone();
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

/// Clamp or re-anchor a logical window rect `(x, y, w, h)` against connected `monitors`
/// `[(mx, my, mw, mh)]`, ensuring at least `(min_w, min_h)` (bounded by monitor dimensions)
/// and moving off-screen windows (e.g. after unplugging a secondary monitor) onto the nearest
/// connected monitor.
pub fn clamp_window_rect_to_monitors(
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    min_w: f64,
    min_h: f64,
    monitors: &[(i32, i32, i32, i32)],
) -> Option<(f64, f64, f64, f64)> {
    if !x.is_finite()
        || !y.is_finite()
        || !w.is_finite()
        || !h.is_finite()
        || !min_w.is_finite()
        || !min_h.is_finite()
    {
        return None;
    }
    let safe_min_w = min_w.max(100.0);
    let safe_min_h = min_h.max(100.0);
    if monitors.is_empty() {
        return Some((x, y, w.max(safe_min_w), h.max(safe_min_h)));
    }
    let valid: Vec<(i32, i32, i32, i32)> = monitors
        .iter()
        .copied()
        .filter(|&(_, _, mw, mh)| mw > 0 && mh > 0)
        .collect();
    if valid.is_empty() {
        return None;
    }

    let x_i = x.round() as i32;
    let y_i = y.round() as i32;
    let x0 = x.round() as i64;
    let y0 = y.round() as i64;
    let x1 = x0.saturating_add(w.round() as i64);
    let y1 = y0.saturating_add(h.round() as i64);
    let mut best_sane: Option<(i64, (i32, i32, i32, i32))> = None;
    for &m in &valid {
        let (mx, my, mw, mh) = m;
        if bounds_is_sane(x_i, y_i, w, h, &[m]) {
            let mx0 = mx as i64;
            let my0 = my as i64;
            let mx1 = mx0.saturating_add(mw as i64);
            let my1 = my0.saturating_add(mh as i64);
            let ix = x1.min(mx1).saturating_sub(x0.max(mx0)).max(0);
            let iy = y1.min(my1).saturating_sub(y0.max(my0)).max(0);
            let area = ix.saturating_mul(iy);
            if best_sane.is_none_or(|(best_area, _)| area > best_area) {
                best_sane = Some((area, m));
            }
        }
    }

    if let Some((_, (mx, my, mw, mh))) = best_sane {
        let mw_f = mw as f64;
        let mh_f = mh as f64;
        let cw = w.max(safe_min_w.min(mw_f)).min(mw_f);
        let ch = h.max(safe_min_h.min(mh_f)).min(mh_f);
        let cx = x.clamp(mx as f64, (mx as f64 + mw_f - cw).max(mx as f64));
        let cy = y.clamp(my as f64, (my as f64 + mh_f - ch).max(my as f64));
        return Some((cx, cy, cw, ch));
    }

    let win_cx = x + w * 0.5;
    let win_cy = y + h * 0.5;
    let (mx, my, mw, mh) = valid.into_iter().min_by(|a, b| {
        let da = (win_cx - (a.0 as f64 + a.2 as f64 * 0.5)).powi(2)
            + (win_cy - (a.1 as f64 + a.3 as f64 * 0.5)).powi(2);
        let db = (win_cx - (b.0 as f64 + b.2 as f64 * 0.5)).powi(2)
            + (win_cy - (b.1 as f64 + b.3 as f64 * 0.5)).powi(2);
        da.total_cmp(&db)
    })?;
    let mw_f = mw as f64;
    let mh_f = mh as f64;
    let cw = w.max(safe_min_w.min(mw_f)).min(mw_f);
    let ch = h.max(safe_min_h.min(mh_f)).min(mh_f);
    let cx =
        (mx as f64 + (mw_f - cw) * 0.5).clamp(mx as f64, (mx as f64 + mw_f - cw).max(mx as f64));
    let cy =
        (my as f64 + (mh_f - ch) * 0.5).clamp(my as f64, (my as f64 + mh_f - ch).max(my as f64));
    Some((cx, cy, cw, ch))
}

#[derive(Deserialize)]
#[serde(untagged)]
enum AccountsRegistryFile {
    List(Vec<AccountProfileSummary>),
    Object {
        #[serde(default)]
        accounts: Vec<AccountProfileSummary>,
        #[serde(default)]
        primary_uid: Option<String>,
    },
}

/// Read registered accounts from `<data_dir>/accounts.json`, returning
/// `(resolved_primary_uid, valid_accounts)`.
pub(crate) fn read_accounts_registry(
    data_dir: &Path,
) -> (Option<String>, Vec<AccountProfileSummary>) {
    let Ok(raw) = fs::read_to_string(accounts_registry_path(data_dir)) else {
        return (None, Vec::new());
    };
    let parsed: AccountsRegistryFile = match serde_json::from_str(&raw) {
        Ok(p) => p,
        Err(_) => return (None, Vec::new()),
    };
    let (explicit_primary, entries) = match parsed {
        AccountsRegistryFile::List(v) => (None, v),
        AccountsRegistryFile::Object {
            accounts,
            primary_uid,
        } => (primary_uid, accounts),
    };
    let valid: Vec<AccountProfileSummary> = entries
        .into_iter()
        .filter(|a| validate_account_uid(&a.uid).is_some())
        .collect();
    let primary = explicit_primary
        .and_then(|u| validate_account_uid(&u).map(str::to_string))
        .filter(|u| valid.iter().any(|a| a.uid == *u))
        .or_else(|| {
            valid
                .iter()
                .find(|a| a.keyring_entry == MASTER_KEY_ENTRY)
                .map(|a| a.uid.clone())
        })
        .or_else(|| {
            valid
                .iter()
                .max_by_key(|a| a.last_active_ms)
                .map(|a| a.uid.clone())
        });
    (primary, valid)
}

#[derive(Deserialize)]
struct SavedSessionProbe {
    #[serde(default)]
    uid: String,
    #[serde(default)]
    cookies: String,
    #[serde(default)]
    encrypted_secrets: String,
}

fn read_saved_session_uid(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let probe: SavedSessionProbe = serde_json::from_str(&raw).ok()?;
    let uid = probe.uid.trim();
    if uid.is_empty()
        || (probe.cookies.trim().is_empty() && probe.encrypted_secrets.trim().is_empty())
    {
        return None;
    }
    validate_account_uid(uid).map(str::to_string)
}

fn load_window_state_at(path: &Path) -> Option<WindowGeometry> {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<WindowGeometry>(&s).ok())
        .filter(|w| w.is_valid())
}

fn save_window_state_at(path: &Path, state: &WindowGeometry) {
    if !state.is_valid() {
        return;
    }
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
        let _ = verify_private_dir(parent);
    }
    if let Ok(json) = serde_json::to_string(state) {
        let _ = write_atomic_private(path, json.as_bytes());
    }
}

fn resolve_primary_uid_with_session(data_dir: &Path) -> Option<String> {
    if let Some(uid) = read_saved_session_uid(&session_path(data_dir)) {
        return Some(uid);
    }
    let (primary, accounts) = read_accounts_registry(data_dir);
    if let Some(ref p_uid) = primary
        && let Some(p) = account_session_path(data_dir, p_uid)
        && read_saved_session_uid(&p).is_some()
    {
        return Some(p_uid.clone());
    }
    let mut sorted = accounts;
    sorted.sort_by_key(|a| std::cmp::Reverse(a.last_active_ms));
    for acct in sorted {
        if let Some(p) = account_session_path(data_dir, &acct.uid)
            && read_saved_session_uid(&p).is_some()
        {
            return Some(acct.uid);
        }
    }
    None
}

/// Return `true` when `uid` matches the primary/default profile (`<data_dir>/session.json`
/// or the primary entry in `<data_dir>/accounts.json`).
pub(crate) fn is_primary_profile_uid(data_dir: &Path, uid: &str) -> bool {
    let Some(clean) = validate_account_uid(uid) else {
        return false;
    };
    if let Some(sess_uid) = read_saved_session_uid(&session_path(data_dir)) {
        return sess_uid == clean;
    }
    let (reg_primary, _) = read_accounts_registry(data_dir);
    reg_primary.as_deref() == Some(clean)
}

fn load_window_state_for_profile(
    data_dir: &Path,
    profile: &AccountProfileTarget,
) -> WindowGeometry {
    match profile {
        AccountProfileTarget::AddAccountStaging => WindowGeometry::default(),
        AccountProfileTarget::Account(uid) => account_window_state_path(data_dir, uid)
            .and_then(|p| load_window_state_at(&p))
            .unwrap_or_default(),
        AccountProfileTarget::PrimaryOrDefault => {
            if let Some(uid) = resolve_primary_uid_with_session(data_dir)
                && let Some(acc_win) = account_window_state_path(data_dir, &uid)
                && let Some(geom) = load_window_state_at(&acc_win)
            {
                return geom;
            }
            load_window_state(data_dir)
        }
    }
}

/// Compute startup window geometry and background color before opening the main GPUI window.
pub fn startup_window_plan(data_dir: &Path) -> StartupWindowPlan {
    startup_window_plan_for_profile(data_dir, &AccountProfileTarget::PrimaryOrDefault)
}

/// Profile-scoped startup window geometry and background color plan.
pub fn startup_window_plan_for_profile(
    data_dir: &Path,
    profile: &AccountProfileTarget,
) -> StartupWindowPlan {
    let (has_saved_session, active_uid) = match profile {
        AccountProfileTarget::AddAccountStaging => (false, None),
        AccountProfileTarget::Account(uid) => {
            let clean = validate_account_uid(uid).map(str::to_string);
            let has_acct = clean
                .as_deref()
                .and_then(|u| account_session_path(data_dir, u))
                .is_some_and(|p| read_saved_session_uid(&p).is_some());
            let has_legacy = !has_acct
                && clean.as_deref().is_some_and(|u| {
                    read_saved_session_uid(&session_path(data_dir)).as_deref() == Some(u)
                });
            (has_acct || has_legacy, clean)
        }
        AccountProfileTarget::PrimaryOrDefault => {
            let resolved = resolve_primary_uid_with_session(data_dir);
            (resolved.is_some(), resolved)
        }
    };

    let settings = match active_uid.as_deref() {
        Some(uid) => load_account_settings(data_dir, uid),
        None => load_shell_settings(data_dir),
    };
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

    let saved = load_window_state_for_profile(data_dir, profile);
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
    saved_chat_window_bounds_for_profile(data_dir, &AccountProfileTarget::PrimaryOrDefault)
}

/// Profile-scoped chat window bounds `(Option<(x, y)>, width, height, maximized)` in logical pixels.
pub fn saved_chat_window_bounds_for_profile(
    data_dir: &Path,
    profile: &AccountProfileTarget,
) -> (Option<(f64, f64)>, f64, f64, bool) {
    let saved = load_window_state_for_profile(data_dir, profile);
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

fn validate_chat_window_bounds(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    maximized: bool,
) -> Option<WindowGeometry> {
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
        return None;
    }
    let is_login = (width - 400.0).abs() <= 4.0 && (height - 640.0).abs() <= 4.0;
    if is_login || width < 420.0 || height < 420.0 {
        return None;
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
    if candidate.is_valid() && candidate.is_chat_layout() {
        Some(candidate)
    } else {
        None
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
    if let Some(candidate) = validate_chat_window_bounds(x, y, width, height, scale, maximized) {
        save_window_state(data_dir, &candidate);
    }
}

/// Profile-scoped persistence for logical chat window bounds.
pub fn save_window_bounds_for_profile(
    data_dir: &Path,
    profile: &AccountProfileTarget,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    maximized: bool,
) {
    let Some(candidate) = validate_chat_window_bounds(x, y, width, height, scale, maximized) else {
        return;
    };
    match profile {
        AccountProfileTarget::AddAccountStaging => {}
        AccountProfileTarget::Account(uid) => {
            if let Some(path) = account_window_state_path(data_dir, uid) {
                save_window_state_at(&path, &candidate);
            }
        }
        AccountProfileTarget::PrimaryOrDefault => {
            if let Some(uid) = resolve_primary_uid_with_session(data_dir)
                && let Some(path) = account_window_state_path(data_dir, &uid)
                && account_session_path(data_dir, &uid).is_some_and(|p| p.is_file())
            {
                save_window_state_at(&path, &candidate);
            }
            save_window_state(data_dir, &candidate);
        }
    }
}

/// Effective download directory: valid existing `last_download_dir`, else valid existing
/// `download_dir`, otherwise OS `default_downloads_dir()`. Never creates deleted directories.
pub fn effective_download_dir(settings: &ShellSettings) -> PathBuf {
    let last = settings.last_download_dir.trim();
    if !last.is_empty() {
        let p = PathBuf::from(last);
        if p.is_dir() {
            return p;
        }
    }
    let trimmed = settings.download_dir.trim();
    if !trimmed.is_empty() {
        let p = PathBuf::from(trimmed);
        if p.is_dir() {
            return p;
        }
    }
    default_downloads_dir()
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;

#[cfg(test)]
mod p3_settings_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "zaly-p3-settings-{tag}-{}-{}",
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
    fn sanitize_and_merge_isolate_account_download_fields_and_preserve_info_panel_width() {
        let dir = temp_dir("iso");
        let mut s = ShellSettings {
            info_panel_width: 900.0,
            last_download_dir: "/tmp/alice-last".into(),
            ..Default::default()
        };
        s.auto_download_threads.insert("thread_1".into());

        let global = sanitize_global_shell_settings(&s);
        assert_eq!(global.info_panel_width, INFO_PANEL_MAX_W);
        assert!(global.last_download_dir.is_empty());
        assert!(global.auto_download_threads.is_empty());

        let mut nan_s = s.clone();
        nan_s.info_panel_width = f32::NAN;
        assert_eq!(
            sanitize_global_shell_settings(&nan_s).info_panel_width,
            INFO_PANEL_DEFAULT_W
        );

        save_account_settings(&dir, "alice", &s);
        let alice = load_account_settings(&dir, "alice");
        assert_eq!(alice.last_download_dir, "/tmp/alice-last");
        assert!(alice.auto_download_threads.contains("thread_1"));

        let bob = load_account_settings(&dir, "bob");
        assert!(bob.last_download_dir.is_empty());
        assert!(bob.auto_download_threads.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn effective_download_dir_prefers_existing_last_then_download_then_default_without_recreating()
    {
        let dir = temp_dir("eff-dl");
        let last = dir.join("last");
        let base = dir.join("base");
        fs::create_dir_all(&last).unwrap();
        fs::create_dir_all(&base).unwrap();

        let s = ShellSettings {
            last_download_dir: last.display().to_string(),
            download_dir: base.display().to_string(),
            ..Default::default()
        };
        assert_eq!(effective_download_dir(&s), last);

        // Delete `last`; must fall back to `base` and never recreate `last`.
        fs::remove_dir_all(&last).unwrap();
        assert_eq!(effective_download_dir(&s), base);
        assert!(!last.exists());

        // Delete `base`; must fall back to default_downloads_dir() without recreating `base`.
        fs::remove_dir_all(&base).unwrap();
        assert_eq!(effective_download_dir(&s), default_downloads_dir());
        assert!(!base.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
