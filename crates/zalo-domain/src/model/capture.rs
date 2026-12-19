//! Pure domain models for multi-monitor screenshot capture, local OCR, and Hotkey Studio.

use serde::{Deserialize, Serialize};

use crate::i18n::{Lang, t};

/// Screenshot capture mode controlling whether Zaly's main window stays visible during capture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    /// Capture the active display as-is with Zaly visible.
    #[default]
    IncludeWindow,
    /// Hide/minimize Zaly briefly, capture the active display, and activate the annotation editor.
    HideWindow,
}

/// Raw RGBA capture of a single physical display (the active monitor under cursor/window).
#[derive(Clone, Debug)]
pub struct CapturedMonitor {
    /// Zero-based index of the captured monitor when known.
    pub display_index: usize,
    /// Logical/virtual screen origin X (px) of this monitor.
    pub origin_x: i32,
    /// Logical/virtual screen origin Y (px) of this monitor.
    pub origin_y: i32,
    /// Physical captured image width in pixels.
    pub width_px: u32,
    /// Physical captured image height in pixels.
    pub height_px: u32,
    /// Backing display DPI scale factor (`>= 1.0`, e.g., `1.0`, `1.25`, `1.5`, `2.0`).
    pub scale_factor: f32,
    /// Tightly packed RGBA8 pixel buffer (`width_px * height_px * 4` bytes).
    pub rgba: Vec<u8>,
}

impl CapturedMonitor {
    /// Logical width in DIPs (`width_px / scale_factor`).
    pub fn logical_width(&self) -> f32 {
        let s = if self.scale_factor.is_finite() && self.scale_factor > 0.25 {
            self.scale_factor
        } else {
            1.0
        };
        self.width_px as f32 / s
    }

    /// Logical height in DIPs (`height_px / scale_factor`).
    pub fn logical_height(&self) -> f32 {
        let s = if self.scale_factor.is_finite() && self.scale_factor > 0.25 {
            self.scale_factor
        } else {
            1.0
        };
        self.height_px as f32 / s
    }
}

/// Downloadable PP-OCRv5 language pack identifiers for Linux and Windows local OCR.
/// (macOS uses built-in Apple Vision with zero download and automatic multi-language detection.)
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum OcrLanguagePack {
    /// Vietnamese, English, and extended Latin scripts (`latin_PP-OCRv5_mobile_rec_onnx`).
    #[default]
    Latin,
    /// Chinese & Japanese (`PP-OCRv5_mobile_rec_onnx`).
    Cjk,
    /// Korean (`korean_PP-OCRv5_mobile_rec_onnx`).
    Korean,
    /// Russian & Cyrillic (`cyrillic_PP-OCRv5_mobile_rec_onnx`).
    Cyrillic,
    /// Thai (`th_PP-OCRv5_mobile_rec_onnx`).
    Thai,
}

impl OcrLanguagePack {
    pub const ALL: [Self; 5] = [
        Self::Latin,
        Self::Cjk,
        Self::Korean,
        Self::Cyrillic,
        Self::Thai,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Latin => "latin",
            Self::Cjk => "cjk",
            Self::Korean => "korean",
            Self::Cyrillic => "cyrillic",
            Self::Thai => "thai",
        }
    }

    pub fn from_id(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cjk" | "zh" | "ja" | "chinese" | "japanese" => Self::Cjk,
            "korean" | "ko" => Self::Korean,
            "cyrillic" | "ru" | "eslav" | "russian" => Self::Cyrillic,
            "thai" | "th" => Self::Thai,
            _ => Self::Latin,
        }
    }

    pub const fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Latin => t(
                lang,
                "Tiếng Việt / Tiếng Anh (Latin)",
                "Vietnamese / English (Latin)",
            ),
            Self::Cjk => t(lang, "Tiếng Trung / Nhật (CJK)", "Chinese / Japanese (CJK)"),
            Self::Korean => t(lang, "Tiếng Hàn (Korean)", "Korean"),
            Self::Cyrillic => t(lang, "Tiếng Nga / Cyrillic", "Russian / Cyrillic"),
            Self::Thai => t(lang, "Tiếng Thái (Thai)", "Thai"),
        }
    }

    /// Approximate total download size (MB) of the recognition model (+ dictionary).
    pub const fn approx_mb(self) -> f32 {
        match self {
            Self::Latin => 8.0,
            Self::Cjk => 16.5,
            Self::Korean => 13.4,
            Self::Cyrillic => 8.0,
            Self::Thai => 7.9,
        }
    }
}

/// Cached installation state for an OCR language pack (kept in memory to avoid per-frame disk I/O).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum OcrPackStatus {
    #[default]
    NotInstalled,
    Downloading {
        pct: u8,
    },
    Installed,
    Error(String),
}

/// Single recognized text line returned by the local OCR engine.
#[derive(Clone, Debug, PartialEq)]
pub struct OcrTextLine {
    pub text: String,
    pub confidence: f32,
    /// Normalized bounding box `[x0, y0, x1, y1]` in `0.0..=1.0`.
    pub bbox: [f32; 4],
}

/// Complete local OCR recognition result.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OcrResult {
    pub text: String,
    pub lines: Vec<OcrTextLine>,
    pub engine_label: String,
}

/// One-shot ShareX-style system hotkey availability probe result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyAvailability {
    /// Shortcut can be registered cleanly (green indicator).
    Available,
    /// Shortcut is already claimed by another app/OS service, e.g. Zalo PC (red indicator).
    Conflict,
    /// Compositor or OS does not expose global grab probing, e.g. Wayland (yellow indicator).
    #[default]
    Unknown,
}

impl HotkeyAvailability {
    pub const fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Available => t(lang, "Khả dụng", "Available"),
            Self::Conflict => t(
                lang,
                "Đang bị ứng dụng khác chiếm",
                "Claimed by another app",
            ),
            Self::Unknown => t(
                lang,
                "Không thể thăm dò (Wayland / hạn chế HĐH)",
                "Cannot probe (Wayland / OS limit)",
            ),
        }
    }
}

/// Sanitize a hotkey combination string such as `"Ctrl+Alt+S"` or `"Cmd+Shift+F"`.
pub fn sanitize_hotkey_combo(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(String::new());
    }
    if trimmed.len() > 48 || trimmed.chars().any(char::is_control) {
        return None;
    }
    let parts: Vec<&str> = trimmed
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() || parts.len() > 5 {
        return None;
    }
    Some(parts.join("+"))
}

/// Default shortcut for capturing a screenshot with Zaly visible.
pub fn default_screenshot_hotkey() -> String {
    if cfg!(target_os = "macos") {
        "Cmd+Alt+S".to_string()
    } else {
        "Ctrl+Alt+S".to_string()
    }
}

/// Default shortcut for hiding Zaly before capturing a screenshot.
pub fn default_screenshot_hide_hotkey() -> String {
    if cfg!(target_os = "macos") {
        "Cmd+Alt+A".to_string()
    } else {
        "Ctrl+Alt+A".to_string()
    }
}
