//! Shell preferences, window geometry, display metrics, and auto-updater models.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Persisted window geometry (`window-state.json`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WindowGeometry {
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub x: i32,
    #[serde(default)]
    pub y: i32,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub scale: f64,
}

impl WindowGeometry {
    /// Returns `true` when persisted dimensions are usable for restoration.
    pub fn is_valid(&self) -> bool {
        self.width >= 200 && self.height >= 200
    }

    /// Only restore the chat layout (`>= 420x420`); never overwrite with the compact QR login window (`400x640`).
    pub fn is_chat_layout(&self) -> bool {
        let (w, h) = self.logical_size();
        let is_login_window = (w - 400.0).abs() <= 4.0 && (h - 640.0).abs() <= 4.0;
        !is_login_window && w >= 420.0 && h >= 420.0
    }

    pub fn logical_size(&self) -> (f64, f64) {
        let s = if self.scale > 0.0 { self.scale } else { 1.0 };
        (self.width as f64 / s, self.height as f64 / s)
    }

    pub fn logical_position(&self) -> (f64, f64) {
        let s = if self.scale > 0.0 { self.scale } else { 1.0 };
        (self.x as f64 / s, self.y as f64 / s)
    }

    pub fn clamped_logical_size(&self, max_w: f64, max_h: f64) -> (f64, f64) {
        let (w, h) = self.logical_size();
        let hi_w = max_w.max(420.0);
        let hi_h = max_h.max(420.0);
        (w.clamp(420.0, hi_w), h.clamp(420.0, hi_h))
    }
}

/// Startup window dimensions and theme background computed before opening the main window.
#[derive(Clone, Debug, PartialEq)]
pub struct StartupWindowPlan {
    pub has_saved_session: bool,
    pub inner_w: f64,
    pub inner_h: f64,
    pub min_w: f64,
    pub min_h: f64,
    pub maximized: bool,
    pub bg_rgba: (u8, u8, u8, u8),
}

/// Display refresh rate and scale metadata detected at runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayInfo {
    pub hz: u32,
    pub model: String,
    pub scale: i32,
    pub full_hz_unlocked: bool,
}

impl Default for DisplayInfo {
    fn default() -> Self {
        Self {
            hz: 120,
            model: String::new(),
            scale: 1,
            full_hz_unlocked: true,
        }
    }
}

/// Default Vietnamese quick-reply templates when declining an incoming call.
pub fn default_quick_replies() -> Vec<String> {
    vec![
        "Anh/em đang bận chút, lát gọi lại nhé!".into(),
        "Đang trong cuộc họp, nhắn tin giúp mình nhé.".into(),
        "Hiện không tiện nghe máy, có việc gì gấp không ạ?".into(),
        "Đang ngoài đường ồn quá, lát về mình gọi lại nha.".into(),
    ]
}

/// Default quick-reaction emoji bar tokens.
pub fn default_quick_react_bar() -> Vec<String> {
    vec![
        "/-heart".to_string(),
        "/-strong".to_string(),
        ":>".to_string(),
        ":o".to_string(),
        ":-((".to_string(),
        ":-h".to_string(),
    ]
}

/// Keep only the bare audio filename and reject path traversal or unsupported extensions.
pub fn sanitize_sound_file_name(raw: &str) -> String {
    let base = Path::new(raw.trim())
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if base.is_empty() {
        return String::new();
    }
    let ok = base
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | ' '));
    let lower = base.to_ascii_lowercase();
    let has_ext = lower.ends_with(".mp3") || lower.ends_with(".wav") || lower.ends_with(".ogg");
    if ok && has_ext && !base.starts_with('.') {
        base.to_string()
    } else {
        String::new()
    }
}

/// Allowed idle auto-lock presets in minutes (`0` disables auto-lock).
pub const AUTO_LOCK_PRESET_MINUTES: &[u16] = &[0, 1, 5, 15, 30, 60];

/// Allowed per-file/video auto-capture size limits (in MiB) for Anti-Recall prefetching.
pub const ANTI_RECALL_MAX_FILE_MB_PRESETS: &[u32] = &[5, 10, 20, 50];

/// Allowed unpinned local Anti-Recall media vault disk quotas (in MiB).
pub const ANTI_RECALL_QUOTA_MB_PRESETS: &[u32] = &[256, 512, 1024, 2048];

/// Runtime Anti-Recall capture policy forwarded from UI settings to the engine background worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AntiRecallPolicy {
    pub enabled: bool,
    pub prefetch_media: bool,
    pub max_file_mb: u32,
    pub quota_mb: u32,
}

impl Default for AntiRecallPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            prefetch_media: true,
            max_file_mb: 20,
            quota_mb: 512,
        }
    }
}

/// Default docked width (logical px) for the right-side conversation Info Panel.
pub const INFO_PANEL_DEFAULT_W: f32 = 304.0;
/// Minimum resizable width (logical px) for the right-side conversation Info Panel.
pub const INFO_PANEL_MIN_W: f32 = 260.0;
/// Maximum resizable width (logical px) for the right-side conversation Info Panel.
pub const INFO_PANEL_MAX_W: f32 = 640.0;

/// Allowed UI text zoom presets in percent (`80%`..`200%`, with `100` = default 1:1 Apple macOS scale).
pub const UI_SCALE_PRESETS: &[u16] = &[80, 90, 100, 110, 125, 150, 200];

pub use crate::model::call::{VideoEffectsConfig, VideoFilter, VirtualBgMode, VirtualBgPreset};

/// Clamp manual UI zoom percentage to the supported range (`80..=200`).
pub const fn sanitize_ui_scale_pct(v: u16) -> u16 {
    if v < 80 {
        80
    } else if v > 200 {
        200
    } else {
        v
    }
}

/// Reveal trigger mode for the collapsed sidebar morphing dock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockRevealMode {
    #[default]
    Click,
    HoverEdge,
}

fn default_wallpaper_brightness() -> f32 {
    1.0
}

/// Global and per-thread chat wallpaper configuration (account-scoped).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WallpaperConfig {
    pub global_path: Option<String>,
    pub global_preset: Option<String>,
    pub per_thread: BTreeMap<String, String>,
    pub opacity: f32,
    #[serde(default = "default_wallpaper_brightness")]
    pub brightness: f32,
    pub blur: bool,
}

impl Default for WallpaperConfig {
    fn default() -> Self {
        Self {
            global_path: None,
            global_preset: None,
            per_thread: BTreeMap::new(),
            opacity: 0.35,
            brightness: 1.0,
            blur: false,
        }
    }
}

impl WallpaperConfig {
    /// Normalize opacity (`0.05..=1.0`), brightness (`0.40..=1.60`), and strip empty/oversized entries.
    pub fn sanitized(&self) -> Self {
        let opacity = if self.opacity.is_finite() {
            self.opacity.clamp(0.05, 1.0)
        } else {
            0.35
        };
        let brightness = if self.brightness.is_finite() {
            self.brightness.clamp(0.40, 1.60)
        } else {
            1.0
        };
        let clean_opt = |opt: &Option<String>| -> Option<String> {
            opt.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty() && s.len() <= 1024)
                .map(str::to_string)
        };
        let per_thread = self
            .per_thread
            .iter()
            .filter_map(|(k, v)| {
                let kt = k.trim();
                let vt = v.trim();
                if kt.is_empty() || vt.is_empty() || kt.len() > 128 || vt.len() > 1024 {
                    None
                } else {
                    Some((kt.to_string(), vt.to_string()))
                }
            })
            .take(512)
            .collect();
        Self {
            global_path: clean_opt(&self.global_path),
            global_preset: clean_opt(&self.global_preset),
            per_thread,
            opacity,
            brightness,
            blur: self.blur,
        }
    }
}

/// Allowed persisted Settings pane identifiers for restoring the last viewed pane.
pub const SETTINGS_TAB_KEYS: &[&str] = &[
    "",
    "general",
    "appearance",
    "privacy",
    "sound",
    "capture_ocr",
    "hotkeys",
    "data",
    "quick_reply",
    "system",
    "features",
];

/// Shell preferences + Zaly settings (`shell-settings.json`, zero secrets).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellSettings {
    pub theme: String,
    pub accent_color: String,
    pub window_translucency: bool,
    pub high_contrast: bool,
    pub reduce_motion: bool,
    pub ui_scale_pct: u16,
    pub ui_font_family: Option<String>,
    pub last_settings_tab: String,
    pub lang: String,
    pub font_size: String,
    pub send_on_enter: bool,
    pub notifications: bool,
    pub notify_hide_preview: bool,
    pub notify_when_focused: bool,
    pub minimize_to_tray: bool,
    pub start_minimized: bool,
    pub sidebar_collapsed: bool,
    pub info_panel_width: f32,
    pub dock_reveal_mode: DockRevealMode,
    pub dock_pill_y_ratio: f32,
    pub composer_fmt_open: bool,
    pub composer_default_style: Option<String>,
    pub wallpaper: WallpaperConfig,
    pub autostart: bool,
    pub auto_check_updates: bool,
    pub cap_60fps: bool,
    pub sound: bool,
    pub sound_in_active_chat: bool,
    pub pin_strangers_group: bool,
    pub media_viewer_bounds: Option<WindowGeometry>,
    pub noti_sound: String,
    pub ringtone: String,
    pub hide_typing: bool,
    pub hide_delivered: bool,
    pub hide_seen: bool,
    pub privacy_hide_preview: bool,
    pub privacy_hide_chat_content: bool,
    pub privacy_hide_avatars: bool,
    pub privacy_hide_names: bool,
    pub privacy_hide_info_panel: bool,
    pub auto_lock_minutes: u16,
    pub quick_reply_enabled: bool,
    pub quick_replies: Vec<String>,
    pub quick_react_default: String,
    pub quick_react_bar: Vec<String>,
    pub download_dir: String,
    pub last_download_dir: String,
    pub auto_download_threads: BTreeSet<String>,
    pub anti_recall_enabled: bool,
    pub anti_recall_show_inline: bool,
    pub anti_recall_prefetch_media: bool,
    pub anti_recall_max_file_mb: u32,
    pub anti_recall_quota_mb: u32,
    pub screenshot_hotkey: String,
    pub screenshot_hide_hotkey: String,
    pub ocr_enabled: bool,
    pub ocr_auto_detect_lightbox: bool,
    pub ocr_active_pack: String,
    pub custom_hotkeys: BTreeMap<String, String>,
    pub call_input_device: String,
    pub call_output_device: String,
    pub call_camera_device: String,
    pub call_noise_suppression: bool,
    pub video_mirror: bool,
    pub video_filter: VideoFilter,
    pub virtual_bg_mode: VirtualBgMode,
    pub virtual_bg_custom_path: Option<String>,
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            accent_color: String::new(),
            window_translucency: true,
            high_contrast: false,
            reduce_motion: false,
            ui_scale_pct: 100,
            ui_font_family: None,
            last_settings_tab: String::new(),
            lang: "vi".into(),
            font_size: "md".into(),
            send_on_enter: true,
            notifications: true,
            notify_hide_preview: false,
            notify_when_focused: false,
            minimize_to_tray: true,
            start_minimized: false,
            sidebar_collapsed: false,
            info_panel_width: INFO_PANEL_DEFAULT_W,
            dock_reveal_mode: DockRevealMode::Click,
            dock_pill_y_ratio: 0.45,
            composer_fmt_open: false,
            composer_default_style: None,
            wallpaper: WallpaperConfig::default(),
            autostart: false,
            auto_check_updates: true,
            cap_60fps: false,
            sound: true,
            sound_in_active_chat: false,
            pin_strangers_group: false,
            media_viewer_bounds: None,
            noti_sound: String::new(),
            ringtone: String::new(),
            hide_typing: false,
            hide_delivered: false,
            hide_seen: false,
            privacy_hide_preview: false,
            privacy_hide_chat_content: false,
            privacy_hide_avatars: false,
            privacy_hide_names: false,
            privacy_hide_info_panel: false,
            auto_lock_minutes: 0,
            quick_reply_enabled: true,
            quick_replies: default_quick_replies(),
            quick_react_default: "/-heart".to_string(),
            quick_react_bar: default_quick_react_bar(),
            download_dir: String::new(),
            last_download_dir: String::new(),
            auto_download_threads: BTreeSet::new(),
            anti_recall_enabled: true,
            anti_recall_show_inline: true,
            anti_recall_prefetch_media: true,
            anti_recall_max_file_mb: 20,
            anti_recall_quota_mb: 512,
            screenshot_hotkey: super::capture::default_screenshot_hotkey(),
            screenshot_hide_hotkey: super::capture::default_screenshot_hide_hotkey(),
            ocr_enabled: true,
            ocr_auto_detect_lightbox: true,
            ocr_active_pack: "latin".to_string(),
            custom_hotkeys: BTreeMap::new(),
            call_input_device: String::new(),
            call_output_device: String::new(),
            call_camera_device: String::new(),
            call_noise_suppression: true,
            video_mirror: true,
            video_filter: VideoFilter::Natural,
            virtual_bg_mode: VirtualBgMode::None,
            virtual_bg_custom_path: None,
        }
    }
}

/// Typed partial update patch for [`ShellSettings`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ShellSettingsPatch {
    pub theme: Option<String>,
    pub accent_color: Option<String>,
    pub window_translucency: Option<bool>,
    pub high_contrast: Option<bool>,
    pub reduce_motion: Option<bool>,
    pub ui_scale_pct: Option<u16>,
    pub ui_font_family: Option<String>,
    pub last_settings_tab: Option<String>,
    pub lang: Option<String>,
    pub font_size: Option<String>,
    pub send_on_enter: Option<bool>,
    pub notifications: Option<bool>,
    pub notify_hide_preview: Option<bool>,
    pub notify_when_focused: Option<bool>,
    pub minimize_to_tray: Option<bool>,
    pub start_minimized: Option<bool>,
    pub sidebar_collapsed: Option<bool>,
    pub info_panel_width: Option<f32>,
    pub dock_reveal_mode: Option<DockRevealMode>,
    pub dock_pill_y_ratio: Option<f32>,
    pub composer_fmt_open: Option<bool>,
    pub composer_default_style: Option<String>,
    pub wallpaper: Option<WallpaperConfig>,
    pub autostart: Option<bool>,
    pub auto_check_updates: Option<bool>,
    pub cap_60fps: Option<bool>,
    pub sound: Option<bool>,
    pub sound_in_active_chat: Option<bool>,
    pub pin_strangers_group: Option<bool>,
    pub media_viewer_bounds: Option<WindowGeometry>,
    pub noti_sound: Option<String>,
    pub ringtone: Option<String>,
    pub hide_typing: Option<bool>,
    pub hide_delivered: Option<bool>,
    pub hide_seen: Option<bool>,
    pub privacy_hide_preview: Option<bool>,
    pub privacy_hide_chat_content: Option<bool>,
    pub privacy_hide_avatars: Option<bool>,
    pub privacy_hide_names: Option<bool>,
    pub privacy_hide_info_panel: Option<bool>,
    pub auto_lock_minutes: Option<u16>,
    pub quick_reply_enabled: Option<bool>,
    pub quick_replies: Option<Vec<String>>,
    pub quick_react_default: Option<String>,
    pub quick_react_bar: Option<Vec<String>>,
    pub download_dir: Option<String>,
    pub last_download_dir: Option<String>,
    pub auto_download_threads: Option<BTreeSet<String>>,
    pub toggle_auto_download_thread: Option<(String, bool)>,
    pub anti_recall_enabled: Option<bool>,
    pub anti_recall_show_inline: Option<bool>,
    pub anti_recall_prefetch_media: Option<bool>,
    pub anti_recall_max_file_mb: Option<u32>,
    pub anti_recall_quota_mb: Option<u32>,
    pub screenshot_hotkey: Option<String>,
    pub screenshot_hide_hotkey: Option<String>,
    pub ocr_enabled: Option<bool>,
    pub ocr_auto_detect_lightbox: Option<bool>,
    pub ocr_active_pack: Option<String>,
    pub custom_hotkeys: Option<BTreeMap<String, String>>,
    pub call_input_device: Option<String>,
    pub call_output_device: Option<String>,
    pub call_camera_device: Option<String>,
    pub call_noise_suppression: Option<bool>,
    pub video_mirror: Option<bool>,
    pub video_filter: Option<VideoFilter>,
    pub virtual_bg_mode: Option<VirtualBgMode>,
    pub virtual_bg_custom_path: Option<String>,
}

impl ShellSettings {
    /// Build a [`VideoEffectsConfig`] snapshot from the persisted shell settings.
    pub fn video_effects_config(&self) -> VideoEffectsConfig {
        VideoEffectsConfig {
            mirror: self.video_mirror,
            filter: self.video_filter,
            virtual_bg: self.virtual_bg_mode,
            custom_bg_path: self.virtual_bg_custom_path.clone(),
        }
    }
    /// Extract engine-level Anti-Recall capture settings.
    pub fn anti_recall_policy(&self) -> AntiRecallPolicy {
        AntiRecallPolicy {
            enabled: self.anti_recall_enabled,
            prefetch_media: self.anti_recall_prefetch_media,
            max_file_mb: if ANTI_RECALL_MAX_FILE_MB_PRESETS.contains(&self.anti_recall_max_file_mb)
            {
                self.anti_recall_max_file_mb
            } else {
                20
            },
            quota_mb: if ANTI_RECALL_QUOTA_MB_PRESETS.contains(&self.anti_recall_quota_mb) {
                self.anti_recall_quota_mb
            } else {
                512
            },
        }
    }
    /// Count active privacy shields (`0..=3`).
    pub fn privacy_count(&self) -> usize {
        [self.hide_typing, self.hide_delivered, self.hide_seen]
            .into_iter()
            .filter(|&x| x)
            .count()
    }

    /// Returns `true` if any of the 5 anti-peek screen privacy protections is enabled.
    pub fn is_anti_peek_active(&self) -> bool {
        self.privacy_hide_preview
            || self.privacy_hide_chat_content
            || self.privacy_hide_avatars
            || self.privacy_hide_names
            || self.privacy_hide_info_panel
    }

    /// Count active anti-peek screen privacy protections (`0..=5`).
    pub fn anti_peek_count(&self) -> usize {
        [
            self.privacy_hide_preview,
            self.privacy_hide_chat_content,
            self.privacy_hide_avatars,
            self.privacy_hide_names,
            self.privacy_hide_info_panel,
        ]
        .into_iter()
        .filter(|&x| x)
        .count()
    }

    /// Apply a typed settings patch while enforcing allowlists and length/path invariants.
    pub fn apply_patch(&self, patch: &ShellSettingsPatch) -> Self {
        let mut out = self.clone();
        macro_rules! copy_opt {
            ($($field:ident),+ $(,)?) => {
                $(if let Some(v) = patch.$field {
                    out.$field = v;
                })+
            };
        }
        copy_opt!(
            send_on_enter,
            notifications,
            notify_hide_preview,
            notify_when_focused,
            minimize_to_tray,
            start_minimized,
            sidebar_collapsed,
            dock_reveal_mode,
            composer_fmt_open,
            autostart,
            auto_check_updates,
            cap_60fps,
            sound,
            sound_in_active_chat,
            pin_strangers_group,
            hide_typing,
            hide_delivered,
            hide_seen,
            privacy_hide_preview,
            privacy_hide_chat_content,
            privacy_hide_avatars,
            privacy_hide_names,
            privacy_hide_info_panel,
            quick_reply_enabled,
            window_translucency,
            high_contrast,
            reduce_motion,
            anti_recall_enabled,
            anti_recall_show_inline,
            anti_recall_prefetch_media,
            ocr_enabled,
            ocr_auto_detect_lightbox,
            call_noise_suppression,
            video_mirror,
            video_filter,
            virtual_bg_mode,
        );
        if let Some(v) = patch.info_panel_width
            && v.is_finite()
        {
            out.info_panel_width = v.clamp(INFO_PANEL_MIN_W, INFO_PANEL_MAX_W);
        }
        if let Some(v) = patch.dock_pill_y_ratio
            && v.is_finite()
        {
            out.dock_pill_y_ratio = v.clamp(0.05, 0.95);
        }
        if let Some(ref s) = patch.composer_default_style {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                out.composer_default_style = None;
            } else if trimmed.len() <= 256 && !trimmed.chars().any(char::is_control) {
                out.composer_default_style = Some(trimmed.to_string());
            }
        }
        if let Some(ref w) = patch.wallpaper {
            out.wallpaper = w.sanitized();
        }
        if let Some(ref g) = patch.media_viewer_bounds
            && g.is_valid()
        {
            out.media_viewer_bounds = Some(g.clone());
        }
        if let Some(v) = patch.auto_lock_minutes
            && AUTO_LOCK_PRESET_MINUTES.contains(&v)
        {
            out.auto_lock_minutes = v;
        }
        if let Some(ref s) = patch.theme
            && matches!(s.as_str(), "dark" | "oled" | "light" | "system")
        {
            out.theme = s.clone();
        }
        if let Some(ref s) = patch.accent_color
            && let Some(clean) = sanitize_accent_color(s)
        {
            out.accent_color = clean;
        }
        if let Some(v) = patch.ui_scale_pct
            && (80..=200).contains(&v)
        {
            out.ui_scale_pct = sanitize_ui_scale_pct(v);
        }
        if let Some(ref s) = patch.ui_font_family {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                out.ui_font_family = None;
            } else if trimmed.chars().count() <= 128 && !trimmed.chars().any(char::is_control) {
                out.ui_font_family = Some(trimmed.to_string());
            }
        }
        if let Some(ref s) = patch.last_settings_tab {
            let clean = s.trim().to_ascii_lowercase();
            if SETTINGS_TAB_KEYS.contains(&clean.as_str()) {
                out.last_settings_tab = clean;
            }
        }
        if let Some(ref s) = patch.lang
            && matches!(s.as_str(), "vi" | "en")
        {
            out.lang = s.clone();
        }
        if let Some(ref s) = patch.font_size
            && matches!(s.as_str(), "sm" | "md" | "lg")
        {
            out.font_size = s.clone();
        }
        if let Some(ref s) = patch.noti_sound {
            out.noti_sound = sanitize_sound_file_name(s);
        }
        if let Some(ref s) = patch.ringtone {
            out.ringtone = sanitize_sound_file_name(s);
        }
        if let Some(ref s) = patch.download_dir {
            out.download_dir = s.trim().trim_end_matches(['/', '\\']).to_string();
        }
        if let Some(ref s) = patch.last_download_dir
            && let Some(clean) = sanitize_abs_dir_patch(s)
        {
            out.last_download_dir = clean;
        }
        let clean_tid = |s: &str| -> Option<String> {
            let t = s.trim();
            (!t.is_empty() && t.len() <= 128 && !t.chars().any(char::is_control))
                .then(|| t.to_string())
        };
        if let Some(ref set) = patch.auto_download_threads {
            out.auto_download_threads =
                set.iter().filter_map(|s| clean_tid(s)).take(2048).collect();
        }
        if let Some((ref tid, enabled)) = patch.toggle_auto_download_thread
            && let Some(clean) = clean_tid(tid)
        {
            if enabled {
                if out.auto_download_threads.len() < 2048 {
                    out.auto_download_threads.insert(clean);
                }
            } else {
                out.auto_download_threads.remove(&clean);
            }
        }
        if let Some(v) = patch.anti_recall_max_file_mb
            && ANTI_RECALL_MAX_FILE_MB_PRESETS.contains(&v)
        {
            out.anti_recall_max_file_mb = v;
        }
        if let Some(v) = patch.anti_recall_quota_mb
            && ANTI_RECALL_QUOTA_MB_PRESETS.contains(&v)
        {
            out.anti_recall_quota_mb = v;
        }
        if let Some(ref s) = patch.screenshot_hotkey
            && let Some(clean) = super::capture::sanitize_hotkey_combo(s)
        {
            out.screenshot_hotkey = clean;
        }
        if let Some(ref s) = patch.screenshot_hide_hotkey
            && let Some(clean) = super::capture::sanitize_hotkey_combo(s)
        {
            out.screenshot_hide_hotkey = clean;
        }
        if let Some(ref s) = patch.ocr_active_pack {
            out.ocr_active_pack = super::capture::OcrLanguagePack::from_id(s).id().to_string();
        }
        if let Some(ref map) = patch.custom_hotkeys {
            out.custom_hotkeys = map
                .iter()
                .filter_map(|(k, v)| {
                    let kt = k.trim();
                    if kt.is_empty() || kt.len() > 64 || kt.chars().any(char::is_control) {
                        return None;
                    }
                    let clean = super::capture::sanitize_hotkey_combo(v)?;
                    Some((kt.to_string(), clean))
                })
                .take(32)
                .collect();
        }
        if let Some(ref arr) = patch.quick_replies {
            out.quick_replies = arr
                .iter()
                .map(|s| s.trim().chars().take(160).collect::<String>())
                .filter(|s| !s.is_empty())
                .take(5)
                .collect();
        }
        if let Some(ref s) = patch.quick_react_default {
            let trimmed = s.trim();
            if !trimmed.is_empty() && trimmed.len() <= 64 {
                out.quick_react_default = trimmed.to_string();
            }
        }
        if let Some(ref arr) = patch.quick_react_bar {
            let next: Vec<String> = arr
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && s.len() <= 64)
                .take(8)
                .collect();
            if !next.is_empty() {
                out.quick_react_bar = next;
            }
        }
        let clean_dev = |s: &str| -> Option<String> {
            let trimmed = s.trim();
            if trimmed.len() <= 512 && !trimmed.chars().any(char::is_control) {
                Some(trimmed.to_string())
            } else {
                None
            }
        };
        if let Some(ref s) = patch.call_input_device
            && let Some(clean) = clean_dev(s)
        {
            out.call_input_device = clean;
        }
        if let Some(ref s) = patch.call_output_device
            && let Some(clean) = clean_dev(s)
        {
            out.call_output_device = clean;
        }
        if let Some(ref s) = patch.call_camera_device
            && let Some(clean) = clean_dev(s)
        {
            out.call_camera_device = clean;
        }
        if let Some(ref s) = patch.virtual_bg_custom_path {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                out.virtual_bg_custom_path = None;
            } else if trimmed.len() <= 1024 && !trimmed.chars().any(char::is_control) {
                out.virtual_bg_custom_path = Some(trimmed.to_string());
            }
        }
        out
    }
}

/// Validate an optional directory path patch (`""` clears; non-empty must be absolute with no `..` or control chars).
fn sanitize_abs_dir_patch(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return Some(String::new());
    }
    if t.len() > 1024 || t.chars().any(char::is_control) {
        return None;
    }
    let bytes = t.as_bytes();
    let is_win_abs = (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\'))
        || t.starts_with(r"\\");
    if !(Path::new(t).is_absolute() || is_win_abs) {
        return None;
    }
    if t.split(['/', '\\']).any(|seg| seg == "..") {
        return None;
    }
    let cleaned = if t.len() > 1 && !(t.len() == 3 && is_win_abs) {
        t.trim_end_matches(['/', '\\'])
    } else {
        t
    };
    Some(cleaned.to_string())
}

/// Validate and normalize an optional custom accent hex string (`""` resets to Apple System Blue;
/// `"#rrggbb"` / `"rrggbb"` normalizes to lowercase `"#rrggbb"`).
pub fn sanitize_accent_color(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(String::new());
    }
    let hex_part = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex_part.len() == 6 && hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(format!("#{}", hex_part.to_ascii_lowercase()))
    } else {
        None
    }
}

/// Installed distribution kind determining whether in-place self-replacement is allowed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstallKind {
    LinuxAppImage(PathBuf),
    PortableBinary(PathBuf),
    SystemPackage,
    MacAppBundle(PathBuf),
}

impl InstallKind {
    pub fn can_self_replace(&self) -> bool {
        !matches!(self, Self::SystemPackage)
    }
}

/// Release metadata retrieved from the updater manifest or GitHub Releases API.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateRelease {
    pub version: String,
    pub notes: String,
    pub pub_date: String,
    pub release_url: String,
    pub asset_url: Option<String>,
    pub sha256: Option<String>,
    pub signature: Option<String>,
    pub size_bytes: Option<u64>,
    pub platform_key: String,
}

/// Auto-updater state machine phase.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(UpdateRelease),
    Downloading {
        release: UpdateRelease,
        downloaded: u64,
        total: u64,
    },
    ReadyToRestart {
        release: UpdateRelease,
        staged_path: PathBuf,
    },
    Applying(UpdateRelease),
    Error(String),
}

/// Full auto-updater status displayed in Settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateState {
    pub phase: UpdatePhase,
    pub last_checked_hm: Option<String>,
    pub install_kind: InstallKind,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self {
            phase: UpdatePhase::Idle,
            last_checked_hm: None,
            install_kind: InstallKind::SystemPackage,
        }
    }
}

impl UpdateState {
    pub fn has_update_notice(&self) -> bool {
        matches!(
            self.phase,
            UpdatePhase::Available(_)
                | UpdatePhase::Downloading { .. }
                | UpdatePhase::ReadyToRestart { .. }
        )
    }

    pub fn available_version(&self) -> Option<&str> {
        match &self.phase {
            UpdatePhase::Available(r)
            | UpdatePhase::Downloading { release: r, .. }
            | UpdatePhase::ReadyToRestart { release: r, .. }
            | UpdatePhase::Applying(r) => Some(r.version.as_str()),
            _ => None,
        }
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;

#[cfg(test)]
mod panel_and_download_tests {
    use super::*;

    #[test]
    fn info_panel_width_last_download_dir_and_auto_download_validate() {
        let base = ShellSettings::default();
        assert_eq!(base.info_panel_width, INFO_PANEL_DEFAULT_W);
        assert!(base.last_download_dir.is_empty());
        assert!(base.auto_download_threads.is_empty());

        let sample_dir = std::env::temp_dir().join("zaly-dl-test");
        let expected = sample_dir
            .to_string_lossy()
            .trim_end_matches(['/', '\\'])
            .to_string();
        assert!(Path::new(&expected).is_absolute());
        let patched_input = format!(" {expected}{} ", std::path::MAIN_SEPARATOR);

        let patched = base.apply_patch(&ShellSettingsPatch {
            info_panel_width: Some(900.0),
            last_download_dir: Some(patched_input),
            toggle_auto_download_thread: Some((" 12345 ".into(), true)),
            ..Default::default()
        });
        assert_eq!(patched.info_panel_width, INFO_PANEL_MAX_W);
        assert_eq!(patched.last_download_dir, expected);
        assert!(patched.auto_download_threads.contains("12345"));

        let rejected = patched.apply_patch(&ShellSettingsPatch {
            info_panel_width: Some(120.0),
            last_download_dir: Some("../relative/path".into()),
            toggle_auto_download_thread: Some(("12345".into(), false)),
            ..Default::default()
        });
        assert_eq!(rejected.info_panel_width, INFO_PANEL_MIN_W);
        assert_eq!(rejected.last_download_dir, expected);
        assert!(!rejected.auto_download_threads.contains("12345"));
    }
}
