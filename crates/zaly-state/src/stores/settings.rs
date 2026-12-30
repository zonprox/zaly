//! Scoped GPUI entity store for shell settings, auto-updater state, quick-react preference, and display metrics.

use std::collections::{BTreeMap, HashMap};

use gpui::EventEmitter;
use zalo_domain::i18n::Lang;
use zalo_domain::model::call::AudioTestPhase;
use zalo_domain::model::capture::{HotkeyAvailability, OcrLanguagePack, OcrPackStatus};
use zalo_domain::model::settings::{DisplayInfo, ShellSettings, ShellSettingsPatch, UpdateState};

use super::types::AppEvent;

#[derive(Debug, Default)]
pub struct SettingsStore {
    pub shell_settings: ShellSettings,
    pub update_state: UpdateState,
    pub quick_react_code: String,
    pub display_info: DisplayInfo,
    pub saved_anti_peek_preset: Option<[bool; 5]>,
    /// Live OS window appearance (`true` = Dark / VibrantDark), synced from `window.appearance()`.
    pub system_is_dark: bool,
    /// Monotonic counter guarding async custom font loading/application against rapid overrides.
    pub font_apply_seq: u64,
    /// Cached PP-OCRv5 pack statuses (updated off-UI-thread, never polled on disk per frame).
    pub ocr_pack_statuses: BTreeMap<OcrLanguagePack, OcrPackStatus>,
    pub ocr_pack_status_loaded: bool,
    /// Cached ShareX-style one-shot OS hotkey availability probe results keyed by combo string.
    pub hotkey_probes: BTreeMap<String, HotkeyAvailability>,
    /// Cached lightweight text-detection results per media URL for Lightbox quick OCR scan.
    pub lightbox_text_hints: HashMap<String, bool>,
    /// Active OCR result overlay inside Lightbox / Media Viewer (`None` when closed).
    pub ocr_overlay_open: bool,
    pub ocr_overlay_busy: bool,
    pub ocr_overlay_text: String,
    pub ocr_overlay_engine: String,
    pub ocr_overlay_error: String,
    /// Pre-call audio & camera testing reactive state.
    pub audio_test_phase: AudioTestPhase,
    pub audio_test_level: f32,
    pub audio_record_ready: bool,
    pub audio_test_session_id: u64,
    pub audio_loopback_ns: bool,
    pub cam_preview_active: bool,
    pub cam_preview_seq: u64,
    pub cam_preview_width: u32,
    pub cam_preview_height: u32,
    pub vbg_model_installed: bool,
    pub vbg_model_downloading: bool,
    pub vbg_model_progress: u8,
    pub vbg_model_error: String,
    pub audio_devices_loading: bool,
    pub devices_loaded: bool,
    pub devices_req_seq: u64,
    pub device_test_gen: u64,
    pub audio_input_devices: Vec<(String, String)>,
    pub audio_output_devices: Vec<(String, String)>,
    pub video_devices: Vec<(String, String, bool)>,
    pub sound_scroll_pending: bool,
}

impl EventEmitter<AppEvent> for SettingsStore {}

impl SettingsStore {
    pub fn new(shell_settings: ShellSettings, update_state: UpdateState) -> Self {
        let quick_react_code = resolve_quick_react_code(&shell_settings);
        let audio_loopback_ns = shell_settings.call_noise_suppression;
        Self {
            shell_settings,
            update_state,
            quick_react_code,
            display_info: DisplayInfo::default(),
            saved_anti_peek_preset: None,
            system_is_dark: true,
            font_apply_seq: 0,
            ocr_pack_statuses: BTreeMap::new(),
            ocr_pack_status_loaded: false,
            hotkey_probes: BTreeMap::new(),
            lightbox_text_hints: HashMap::new(),
            ocr_overlay_open: false,
            ocr_overlay_busy: false,
            ocr_overlay_text: String::new(),
            ocr_overlay_engine: String::new(),
            ocr_overlay_error: String::new(),
            audio_test_phase: AudioTestPhase::Idle,
            audio_test_level: 0.0,
            audio_record_ready: false,
            audio_test_session_id: 0,
            audio_loopback_ns,
            cam_preview_active: false,
            cam_preview_seq: 0,
            cam_preview_width: 0,
            cam_preview_height: 0,
            vbg_model_installed: false,
            vbg_model_downloading: false,
            vbg_model_progress: 0,
            vbg_model_error: String::new(),
            audio_devices_loading: false,
            devices_loaded: false,
            devices_req_seq: 0,
            device_test_gen: 0,
            audio_input_devices: Vec::new(),
            audio_output_devices: Vec::new(),
            video_devices: Vec::new(),
            sound_scroll_pending: false,
        }
    }

    /// Reset transient audio/camera test & preview flags when tearing down device tests.
    pub fn reset_device_tests(&mut self) {
        self.device_test_gen = self.device_test_gen.wrapping_add(1);
        self.audio_test_phase = AudioTestPhase::Idle;
        self.audio_test_level = 0.0;
        self.audio_record_ready = false;
        self.cam_preview_active = false;
        self.cam_preview_seq = 0;
        self.cam_preview_width = 0;
        self.cam_preview_height = 0;
        self.vbg_model_error.clear();
    }

    /// Resolve whether the active UI theme is dark, honoring `"system"` via `system_is_dark`.
    pub fn is_dark_effective(&self) -> bool {
        match self
            .shell_settings
            .theme
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "light" => false,
            "system" => self.system_is_dark,
            _ => true,
        }
    }

    /// Returns `true` when the pure-black `"oled"` theme variant is selected.
    pub fn is_oled(&self) -> bool {
        self.shell_settings
            .theme
            .trim()
            .eq_ignore_ascii_case("oled")
    }

    pub fn lang(&self) -> Lang {
        Lang::from_code(&self.shell_settings.lang)
    }

    pub fn apply_shell_settings(&mut self, settings: ShellSettings) {
        self.quick_react_code = resolve_quick_react_code(&settings);
        self.shell_settings = settings;
        self.saved_anti_peek_preset = None;
    }

    /// Snapshot the 5 anti-peek flags `[preview, chat_content, avatars, names, info_panel]`.
    pub fn anti_peek_mask(&self) -> [bool; 5] {
        [
            self.shell_settings.privacy_hide_preview,
            self.shell_settings.privacy_hide_chat_content,
            self.shell_settings.privacy_hide_avatars,
            self.shell_settings.privacy_hide_names,
            self.shell_settings.privacy_hide_info_panel,
        ]
    }

    /// Compute a patch toggling anti-peek mode OFF (saving active flags) or ON (restoring preset).
    pub fn compute_anti_peek_toggle_patch(&mut self) -> ShellSettingsPatch {
        let target = if self.shell_settings.is_anti_peek_active() {
            self.saved_anti_peek_preset = Some(self.anti_peek_mask());
            [false; 5]
        } else {
            self.saved_anti_peek_preset
                .take()
                .filter(|preset| preset.iter().any(|&v| v))
                .unwrap_or([true; 5])
        };
        ShellSettingsPatch {
            privacy_hide_preview: Some(target[0]),
            privacy_hide_chat_content: Some(target[1]),
            privacy_hide_avatars: Some(target[2]),
            privacy_hide_names: Some(target[3]),
            privacy_hide_info_panel: Some(target[4]),
            ..Default::default()
        }
    }
}

fn resolve_quick_react_code(settings: &ShellSettings) -> String {
    if !settings.quick_react_default.is_empty() {
        settings.quick_react_default.clone()
    } else {
        settings
            .quick_react_bar
            .first()
            .cloned()
            .unwrap_or_else(|| "/-heart".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anti_peek_toggle_enables_all_then_saves_and_restores_partial_preset() {
        let mut store = SettingsStore::new(ShellSettings::default(), UpdateState::default());
        assert!(!store.shell_settings.is_anti_peek_active());
        assert_eq!(store.anti_peek_mask(), [false; 5]);

        // Inactive with no preset -> enables all 5.
        let p_on = store.compute_anti_peek_toggle_patch();
        let next = store.shell_settings.apply_patch(&p_on);
        store.apply_shell_settings(next);
        assert_eq!(store.anti_peek_mask(), [true; 5]);
        assert!(store.saved_anti_peek_preset.is_none());

        // Customize to a partial preset.
        let custom = store.shell_settings.apply_patch(&ShellSettingsPatch {
            privacy_hide_chat_content: Some(false),
            privacy_hide_avatars: Some(false),
            ..Default::default()
        });
        store.apply_shell_settings(custom);
        assert_eq!(store.anti_peek_mask(), [true, false, false, true, true]);

        // Toggle OFF -> saves partial preset and disables all 5.
        let p_off = store.compute_anti_peek_toggle_patch();
        let saved = store.saved_anti_peek_preset;
        assert_eq!(saved, Some([true, false, false, true, true]));
        let off_settings = store.shell_settings.apply_patch(&p_off);
        store.apply_shell_settings(off_settings);
        store.saved_anti_peek_preset = saved;
        assert_eq!(store.anti_peek_mask(), [false; 5]);

        // Toggle ON -> restores the saved partial preset.
        let p_restore = store.compute_anti_peek_toggle_patch();
        let restored = store.shell_settings.apply_patch(&p_restore);
        store.apply_shell_settings(restored);
        assert_eq!(store.anti_peek_mask(), [true, false, false, true, true]);
        assert!(store.saved_anti_peek_preset.is_none());
    }

    #[test]
    fn anti_peek_manual_patch_clears_stale_preset() {
        let mut store = SettingsStore::new(ShellSettings::default(), UpdateState::default());
        store.saved_anti_peek_preset = Some([true, false, false, false, false]);

        let updated = store.shell_settings.apply_patch(&ShellSettingsPatch {
            privacy_hide_names: Some(false),
            ..Default::default()
        });
        store.apply_shell_settings(updated);
        assert!(store.saved_anti_peek_preset.is_none());

        // With empty/cleared preset, toggle ON enables all 5.
        let p_on = store.compute_anti_peek_toggle_patch();
        let all_on = store.shell_settings.apply_patch(&p_on);
        assert_eq!(all_on.anti_peek_count(), 5);
    }
}
